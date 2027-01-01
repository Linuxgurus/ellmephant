use std::io::{Read, Seek};
use std::path::Path;
use std::sync::Arc;

use candle_core::quantized::gguf_file;
use candle_core::quantized::tokenizer::TokenizerFromGguf;
use candle_core::{DType, Device, Module, Result as CandleResult, Tensor};
use candle_transformers::models::with_tracing::QMatMul;
use candle_transformers::quantized_nn::RmsNorm;
use candle_transformers::utils::repeat_kv;
use tokenizers::Tokenizer;

use crate::embed::Embedder;
use crate::embed::l2_normalize;
use crate::embed::qwen3::chunk_ranges;
use crate::embed::tokenize;
use crate::error::{Error, Result};

pub const MODEL_ID: &str = "Qwen/Qwen3-Embedding-0.6B-GGUF";

pub fn matches(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.contains("qwen3-embedding") || m.contains("qwen3_embedding")
}

#[derive(Debug, Clone)]
pub struct Options<'a> {
    pub model_id: &'a str,
    pub dim: usize,
    pub device: &'a str,
    pub instruction: &'a str,
    pub max_len: usize,
}

impl<'a> Options<'a> {
    pub fn new(model_id: &'a str, dim: usize, device: &'a str, instruction: &'a str) -> Self {
        Self {
            model_id,
            dim,
            device,
            instruction,
            max_len: crate::embed::tokenize::BatchConfig::default().max_len,
        }
    }
}

fn candle(err: candle_core::Error, what: &str) -> Error {
    Error::Model(format!("{what}: {err}"))
}

fn device_from(name: &str) -> Result<Device> {
    match name {
        "cpu" => Ok(Device::Cpu),
        "metal" => Device::new_metal(0)
            .map_err(|e| Error::Config(format!("cannot open metal device 0: {e}"))),
        other => Err(Error::Config(format!(
            "invalid device {other:?} (want {})",
            crate::config::DEVICES.join("|")
        ))),
    }
}

const CHUNK_OVERLAP: usize = 64;
const FORWARD_BATCH: usize = 8;

struct Gguf<R: Read + Seek> {
    ct: gguf_file::Content,
    reader: R,
    device: Device,
}

impl<R: Read + Seek> Gguf<R> {
    fn qmatmul(&mut self, name: &str) -> CandleResult<QMatMul> {
        let ws = self.ct.tensor(&mut self.reader, name, &self.device)?;
        let ws = normalize_rank(ws, 2)?;
        QMatMul::from_weights(ws.into())
    }

    fn rms_norm(&mut self, name: &str, eps: f64) -> CandleResult<RmsNorm> {
        let ws = self.ct.tensor(&mut self.reader, name, &self.device)?;
        let ws = normalize_rank(ws, 1)?;
        RmsNorm::from_qtensor(ws, eps)
    }

    fn tensor(&mut self, name: &str) -> CandleResult<candle_core::quantized::QTensor> {
        self.ct.tensor(&mut self.reader, name, &self.device)
    }

    fn metadata(&self) -> &std::collections::HashMap<String, gguf_file::Value> {
        &self.ct.metadata
    }
}

#[derive(Debug, Clone)]
struct Rotary {
    sin: Tensor,
    cos: Tensor,
}

impl Rotary {
    fn new(head_dim: usize, max_pos: usize, rope_theta: f64, dev: &Device) -> CandleResult<Self> {
        let inv_freq: Vec<f32> = (0..head_dim)
            .step_by(2)
            .map(|i| 1f32 / rope_theta.powf(i as f64 / head_dim as f64) as f32)
            .collect();
        let inv_freq_len = inv_freq.len();
        let inv_freq = Tensor::from_vec(inv_freq, (1, inv_freq_len), dev)?;
        let t = Tensor::arange(0u32, max_pos as u32, dev)?
            .to_dtype(DType::F32)?
            .reshape((max_pos, 1))?;
        let freqs = t.matmul(&inv_freq)?;
        Ok(Self {
            sin: freqs.sin()?,
            cos: freqs.cos()?,
        })
    }

    fn apply(&self, q: &Tensor, k: &Tensor, offset: usize) -> CandleResult<(Tensor, Tensor)> {
        let (_, _, seq_len, _) = q.dims4()?;
        let cos = self.cos.narrow(0, offset, seq_len)?;
        let sin = self.sin.narrow(0, offset, seq_len)?;
        let q_embed = candle_nn::rotary_emb::rope(&q.contiguous()?, &cos, &sin)?;
        let k_embed = candle_nn::rotary_emb::rope(&k.contiguous()?, &cos, &sin)?;
        Ok((q_embed, k_embed))
    }
}

#[derive(Debug, Clone)]
struct Mlp {
    gate: QMatMul,
    up: QMatMul,
    down: QMatMul,
}

impl Mlp {
    fn new<R: Read + Seek>(gg: &mut Gguf<R>, prefix: &str) -> CandleResult<Self> {
        Ok(Self {
            gate: gg.qmatmul(&format!("{prefix}.ffn_gate.weight"))?,
            up: gg.qmatmul(&format!("{prefix}.ffn_up.weight"))?,
            down: gg.qmatmul(&format!("{prefix}.ffn_down.weight"))?,
        })
    }

    fn forward(&self, x: &Tensor) -> CandleResult<Tensor> {
        let gate = self.gate.forward(x)?.silu()?;
        let up = self.up.forward(x)?;
        self.down.forward(&(gate * up)?)
    }
}

#[derive(Debug, Clone)]
struct Attention {
    q_proj: QMatMul,
    k_proj: QMatMul,
    v_proj: QMatMul,
    o_proj: QMatMul,
    q_norm: RmsNorm,
    k_norm: RmsNorm,
    num_heads: usize,
    num_kv_heads: usize,
    num_kv_groups: usize,
    head_dim: usize,
    hidden_size: usize,
    rotary: Arc<Rotary>,
}

impl Attention {
    #[allow(clippy::too_many_arguments)]
    fn new<R: Read + Seek>(
        gg: &mut Gguf<R>,
        num_heads: usize,
        num_kv_heads: usize,
        head_dim: usize,
        rms_norm_eps: f64,
        rotary: Arc<Rotary>,
        prefix: &str,
    ) -> CandleResult<Self> {
        let hidden_size = num_heads * head_dim;
        Ok(Self {
            q_proj: gg.qmatmul(&format!("{prefix}.attn_q.weight"))?,
            k_proj: gg.qmatmul(&format!("{prefix}.attn_k.weight"))?,
            v_proj: gg.qmatmul(&format!("{prefix}.attn_v.weight"))?,
            o_proj: gg.qmatmul(&format!("{prefix}.attn_output.weight"))?,
            q_norm: gg.rms_norm(&format!("{prefix}.attn_q_norm.weight"), rms_norm_eps)?,
            k_norm: gg.rms_norm(&format!("{prefix}.attn_k_norm.weight"), rms_norm_eps)?,
            num_heads,
            num_kv_heads,
            num_kv_groups: num_heads / num_kv_heads,
            head_dim,
            hidden_size,
            rotary,
        })
    }

    fn forward(&self, x: &Tensor, mask: Option<&Tensor>) -> CandleResult<Tensor> {
        let (b, l, _) = x.dims3()?;
        let q = self.q_proj.forward(x)?;
        let k = self.k_proj.forward(x)?;
        let v = self.v_proj.forward(x)?;

        let q = q
            .reshape((b, l, self.num_heads, self.head_dim))?
            .transpose(1, 2)?;
        let k = k
            .reshape((b, l, self.num_kv_heads, self.head_dim))?
            .transpose(1, 2)?;
        let v = v
            .reshape((b, l, self.num_kv_heads, self.head_dim))?
            .transpose(1, 2)?;

        let q_flat = self.q_norm.forward(&q.flatten(0, 2)?)?;
        let k_flat = self.k_norm.forward(&k.flatten(0, 2)?)?;
        let q = q_flat.reshape((b, self.num_heads, l, self.head_dim))?;
        let k = k_flat.reshape((b, self.num_kv_heads, l, self.head_dim))?;

        let (q, k) = self.rotary.apply(&q, &k, 0)?;
        let k = repeat_kv(k, self.num_kv_groups)?.contiguous()?;
        let v = repeat_kv(v, self.num_kv_groups)?.contiguous()?;

        let scale = 1.0 / (self.head_dim as f64).sqrt();
        let mut scores = (q.contiguous()?.matmul(&k.transpose(2, 3)?)? * scale)?;
        if let Some(m) = mask {
            scores = scores.broadcast_add(m)?;
        }
        let probs = candle_nn::ops::softmax_last_dim(&scores)?;
        let ctx = probs.matmul(&v)?;
        let ctx = ctx.transpose(1, 2)?.reshape((b, l, self.hidden_size))?;
        self.o_proj.forward(&ctx)
    }
}

#[derive(Debug, Clone)]
struct Layer {
    ln1: RmsNorm,
    attn: Attention,
    ln2: RmsNorm,
    mlp: Mlp,
}

impl Layer {
    #[allow(clippy::too_many_arguments)]
    fn new<R: Read + Seek>(
        gg: &mut Gguf<R>,
        num_heads: usize,
        num_kv_heads: usize,
        head_dim: usize,
        rms_norm_eps: f64,
        rotary: Arc<Rotary>,
        layer_idx: usize,
    ) -> CandleResult<Self> {
        let prefix = format!("blk.{layer_idx}");
        Ok(Self {
            ln1: gg.rms_norm(&format!("{prefix}.attn_norm.weight"), rms_norm_eps)?,
            attn: Attention::new(
                gg,
                num_heads,
                num_kv_heads,
                head_dim,
                rms_norm_eps,
                rotary,
                &prefix,
            )?,
            ln2: gg.rms_norm(&format!("{prefix}.ffn_norm.weight"), rms_norm_eps)?,
            mlp: Mlp::new(gg, &prefix)?,
        })
    }

    fn forward(&self, x: &Tensor, mask: Option<&Tensor>) -> CandleResult<Tensor> {
        let h = self.ln1.forward(x)?;
        let h = self.attn.forward(&h, mask)?;
        let x = (x + h)?;
        let h = self.ln2.forward(&x)?;
        let h = self.mlp.forward(&h)?;
        x + h
    }
}

fn normalize_rank(
    qt: candle_core::quantized::QTensor,
    rank: usize,
) -> CandleResult<candle_core::quantized::QTensor> {
    let dims: Vec<usize> = qt.shape().dims().to_vec();
    if dims.len() == rank {
        return Ok(qt);
    }
    if dims.len() > rank && dims[..dims.len() - rank].iter().all(|&d| d == 1) {
        let shape = dims[dims.len() - rank..].to_vec();
        let data = qt.data()?;
        let storage = candle_core::quantized::QStorage::from_data(data, &qt.device(), qt.dtype())?;
        return candle_core::quantized::QTensor::new(storage, shape);
    }
    candle_core::bail!("unexpected quantized tensor shape {dims:?} for rank {rank}");
}

#[derive(Debug)]
struct Model {
    embed_tokens: candle_core::quantized::QTensor,
    layers: Vec<Layer>,
    norm: RmsNorm,
    device: Device,
    hidden_size: usize,
}

impl Model {
    fn from_gguf<R: Read + Seek>(
        ct: gguf_file::Content,
        reader: &mut R,
        device: &Device,
    ) -> CandleResult<Self> {
        let mut gg = Gguf {
            ct,
            reader,
            device: device.clone(),
        };
        let md = |s: &str| -> CandleResult<&gguf_file::Value> {
            gg.metadata()
                .get(s)
                .ok_or_else(|| candle_core::Error::Msg(format!("missing gguf metadata {s}")))
        };
        let num_heads = md("qwen3.attention.head_count")?.to_u32()? as usize;
        let num_kv_heads = md("qwen3.attention.head_count_kv")?.to_u32()? as usize;
        let head_dim = md("qwen3.attention.key_length")?.to_u32()? as usize;
        let num_layers = md("qwen3.block_count")?.to_u32()? as usize;
        let hidden_size = md("qwen3.embedding_length")?.to_u32()? as usize;
        let max_pos = md("qwen3.context_length")?.to_u32()? as usize;
        let rms_norm_eps = md("qwen3.attention.layer_norm_rms_epsilon")?.to_f32()? as f64;
        let rope_theta = md("qwen3.rope.freq_base")?.to_f32()? as f64;

        let embed_tokens = normalize_rank(gg.tensor("token_embd.weight")?, 2)?;
        let rotary = Arc::new(Rotary::new(head_dim, max_pos, rope_theta, device)?);
        let mut layers = Vec::with_capacity(num_layers);
        for i in 0..num_layers {
            layers.push(Layer::new(
                &mut gg,
                num_heads,
                num_kv_heads,
                head_dim,
                rms_norm_eps,
                rotary.clone(),
                i,
            )?);
        }
        let norm = gg.rms_norm("output_norm.weight", rms_norm_eps)?;
        Ok(Self {
            embed_tokens,
            layers,
            norm,
            device: device.clone(),
            hidden_size,
        })
    }

    fn forward_hidden(&self, input: &Tensor) -> CandleResult<Tensor> {
        let (b, l) = input.dims2()?;
        let mut h = self.embed_tokens.embedding(input)?.to_dtype(DType::F32)?;
        let mask = if l > 1 {
            let minf = f32::NEG_INFINITY;
            let vals: Vec<f32> = (0..l)
                .flat_map(|i| (0..l).map(move |j| if j <= i { 0.0 } else { minf }))
                .collect();
            let m = Tensor::from_slice(&vals, (1, 1, l, l), &self.device)?;
            Some(m.expand((b, 1, l, l))?)
        } else {
            None
        };
        for layer in &self.layers {
            h = layer.forward(&h, mask.as_ref())?;
        }
        self.norm.forward(&h)
    }
}

pub struct Qwen3GgufEmbedder {
    model: Model,
    tokenizer: Tokenizer,
    model_id: String,
    instruction: String,
    dim: usize,
    max_len: usize,
}

impl Qwen3GgufEmbedder {
    pub fn load(gguf_path: &Path, opts: &Options<'_>) -> Result<Self> {
        let device = device_from(opts.device)?;
        let mut file = std::fs::File::open(gguf_path)
            .map_err(|e| Error::Model(format!("open {}: {e}", gguf_path.display())))?;
        let ct = gguf_file::Content::read(&mut file)
            .map_err(|e| candle(e, &format!("read gguf {}", gguf_path.display())))?;
        let tokenizer = Tokenizer::from_gguf(&ct)
            .map_err(|e| candle(e, &format!("gguf tokenizer {}", gguf_path.display())))?;
        let model = Model::from_gguf(ct, &mut file, &device)
            .map_err(|e| candle(e, "build quantized qwen3"))?;
        if model.hidden_size != opts.dim {
            return Err(Error::Model(format!(
                "model hidden size {} but {} is configured",
                model.hidden_size, opts.dim
            )));
        }
        let instruction = if opts.instruction.trim().is_empty() {
            crate::config::DEFAULT_INSTRUCTION.to_string()
        } else {
            opts.instruction.trim().to_string()
        };
        Ok(Self {
            model,
            tokenizer,
            model_id: opts.model_id.to_string(),
            instruction,
            dim: opts.dim,
            max_len: opts.max_len,
        })
    }

    fn finish_vector(&self, vector: &mut [f32]) -> Result<()> {
        if vector.len() != self.dim {
            return Err(Error::Model(format!(
                "model produced dim {} but {} is configured",
                vector.len(),
                self.dim
            )));
        }
        l2_normalize(vector);
        Ok(())
    }

    fn forward_batch(&self, sequences: &[&[u32]]) -> Result<Vec<Vec<f32>>> {
        if sequences.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(sequences.len());
        for batch in sequences.chunks(FORWARD_BATCH) {
            if batch.iter().any(|seq| seq.is_empty()) {
                return Err(Error::Config("empty tokenization".into()));
            }
            let width = batch.iter().map(|seq| seq.len()).max().unwrap_or(0);
            let mut flat = vec![0u32; batch.len() * width];
            for (row, seq) in batch.iter().enumerate() {
                flat[row * width..row * width + seq.len()].copy_from_slice(seq);
            }
            let input = Tensor::from_vec(flat, (batch.len(), width), &self.model.device)
                .map_err(|e| candle(e, "input tensor"))?;
            let hidden = self
                .model
                .forward_hidden(&input)
                .map_err(|e| candle(e, "quantized qwen3 forward"))?;
            for (row, seq) in batch.iter().enumerate() {
                let pooled = hidden
                    .narrow(0, row, 1)
                    .and_then(|t| t.narrow(1, seq.len() - 1, 1))
                    .and_then(|t| t.flatten_all())
                    .map_err(|e| candle(e, "pool last token"))?;
                let mut vector: Vec<f32> =
                    pooled.to_vec1().map_err(|e| candle(e, "read vector"))?;
                self.finish_vector(&mut vector)?;
                out.push(vector);
            }
        }
        Ok(out)
    }

    fn embed_tokenized(&self, tokenized: &[Vec<u32>]) -> Result<Vec<Vec<f32>>> {
        if tokenized.is_empty() {
            return Ok(Vec::new());
        }
        let ranges: Vec<Vec<(usize, usize)>> = tokenized
            .iter()
            .map(|ids| chunk_ranges(ids.len(), self.max_len, CHUNK_OVERLAP))
            .collect();
        let sequences: Vec<&[u32]> = ranges
            .iter()
            .enumerate()
            .flat_map(|(ti, rs)| rs.iter().map(move |&(s, e)| &tokenized[ti][s..e]))
            .collect();
        let vectors = self.forward_batch(&sequences)?;
        let mut outputs = Vec::with_capacity(tokenized.len());
        let mut cursor = 0;
        for rs in &ranges {
            if rs.len() == 1 {
                outputs.push(vectors[cursor].clone());
                cursor += 1;
                continue;
            }
            let mut sum = vec![0.0f32; self.dim];
            let mut weight_total = 0.0f32;
            for &(s, e) in rs {
                let vector = &vectors[cursor];
                cursor += 1;
                let weight = (e - s) as f32;
                for (acc, value) in sum.iter_mut().zip(vector) {
                    *acc += value * weight;
                }
                weight_total += weight;
            }
            if weight_total > 0.0 {
                for value in &mut sum {
                    *value /= weight_total;
                }
            }
            l2_normalize(&mut sum);
            outputs.push(sum);
        }
        Ok(outputs)
    }

    fn embed_text(&self, text: &str) -> Result<Vec<f32>> {
        let ids = tokenize::encode(&self.tokenizer, text)?;
        if ids.is_empty() {
            return Err(Error::Config("empty tokenization".into()));
        }
        let mut out = self.embed_tokenized(&[ids])?;
        out.pop()
            .ok_or_else(|| Error::Config("empty embed batch".into()))
    }

    fn encode_raw(&self, text: &str) -> Result<Vec<u32>> {
        let encoded = self
            .tokenizer
            .encode(text, false)
            .map_err(|e| Error::Config(format!("tokenize: {e}")))?;
        Ok(encoded.get_ids().to_vec())
    }
}

impl Embedder for Qwen3GgufEmbedder {
    fn dim(&self) -> usize {
        self.dim
    }

    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let mut tokenized = Vec::with_capacity(texts.len());
        for text in texts {
            let ids = tokenize::encode(&self.tokenizer, text)?;
            if ids.is_empty() {
                return Err(Error::Config("empty tokenization".into()));
            }
            tokenized.push(ids);
        }
        self.embed_tokenized(&tokenized)
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let prefixed = if self.instruction.is_empty() {
            text.to_string()
        } else {
            format!("Instruct: {}\nQuery: {text}", self.instruction)
        };
        self.embed_text(&prefixed)
    }

    fn chunk_document(&self, key: &str, title: &str, body: &str) -> Result<Vec<String>> {
        crate::embed::chunk_document_with(
            key,
            title,
            body,
            |text| self.encode_raw(text),
            |ids| {
                self.tokenizer
                    .decode(ids, false)
                    .map_err(|e| Error::Config(format!("decode chunk: {e}")))
            },
        )
    }
}
