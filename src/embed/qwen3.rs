pub const MODEL_ID: &str = "Qwen/Qwen3-Embedding-0.6B";

pub fn matches(model: &str) -> bool {
    model.to_ascii_lowercase().contains("qwen3-embedding")
}

#[derive(Debug, Clone)]
pub struct Options<'a> {
    pub model_id: &'a str,
    pub dim: usize,
    pub device: &'a str,
    pub precision: &'a str,
    pub instruction: &'a str,
    pub max_len: usize,
}

impl<'a> Options<'a> {
    pub fn new(dim: usize, device: &'a str, precision: &'a str, instruction: &'a str) -> Self {
        Self {
            model_id: MODEL_ID,
            dim,
            device,
            precision,
            instruction,
            max_len: crate::embed::tokenize::BatchConfig::default().max_len,
        }
    }
}

#[cfg(feature = "encoder")]
pub use real::Qwen3Embedder;

#[cfg(any(feature = "encoder", test))]
pub(super) fn chunk_ranges(len: usize, window: usize, overlap: usize) -> Vec<(usize, usize)> {
    if window == 0 || len <= window {
        return vec![(0, len)];
    }
    let stride = window.saturating_sub(overlap).max(1);
    let mut ranges = Vec::new();
    let mut start = 0;
    loop {
        let end = (start + window).min(len);
        ranges.push((start, end));
        if end == len {
            break;
        }
        start += stride;
    }
    ranges
}

#[cfg(not(feature = "encoder"))]
pub use stub::Qwen3Embedder;
#[cfg(feature = "encoder")]
mod real {
    use std::borrow::Cow;
    use std::path::Path;

    use candle_core::safetensors::MmapedSafetensors;
    use candle_core::{DType, Device, Shape, Tensor};
    use candle_nn::var_builder::SimpleBackend;
    use candle_nn::{Init, VarBuilder};
    use candle_transformers::models::qwen3;
    use tokenizers::Tokenizer;

    use super::Options;
    use crate::config::DEFAULT_INSTRUCTION;
    use crate::embed::Embedder;
    use crate::embed::l2_normalize;
    use crate::embed::tokenize::{self, BatchConfig, PaddingSide};
    use crate::error::{Error, Result};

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

    fn dtype_from(name: &str) -> Result<DType> {
        match name {
            "bf16" => Ok(DType::BF16),
            "f16" => Ok(DType::F16),
            "f32" => Ok(DType::F32),
            other => Err(Error::Config(format!(
                "invalid precision {other:?} (want {})",
                crate::config::PRECISIONS.join("|")
            ))),
        }
    }

    struct ModelPrefixBackend {
        inner: MmapedSafetensors,
        strip: bool,
    }

    impl ModelPrefixBackend {
        fn new(inner: MmapedSafetensors) -> Self {
            let strip = !inner
                .tensors()
                .iter()
                .any(|(name, _)| name == "model.embed_tokens.weight");
            Self { inner, strip }
        }

        fn remap<'a>(&self, name: &'a str) -> Cow<'a, str> {
            match (self.strip, name.strip_prefix("model.")) {
                (true, Some(rest)) => Cow::Borrowed(rest),
                _ => Cow::Borrowed(name),
            }
        }
    }

    impl SimpleBackend for ModelPrefixBackend {
        fn get(
            &self,
            s: Shape,
            name: &str,
            h: Init,
            dtype: DType,
            dev: &Device,
        ) -> candle_core::Result<Tensor> {
            SimpleBackend::get(&self.inner, s, &self.remap(name), h, dtype, dev)
        }

        fn get_unchecked(
            &self,
            name: &str,
            dtype: DType,
            dev: &Device,
        ) -> candle_core::Result<Tensor> {
            SimpleBackend::get_unchecked(&self.inner, &self.remap(name), dtype, dev)
        }

        fn contains_tensor(&self, name: &str) -> bool {
            SimpleBackend::contains_tensor(&self.inner, &self.remap(name))
        }
    }

    pub struct Qwen3Embedder {
        model: qwen3::Model,
        tokenizer: Tokenizer,
        device: Device,
        model_id: String,
        instruction: String,
        dim: usize,
        max_len: usize,
    }

    const CHUNK_OVERLAP: usize = 64;
    const FORWARD_BATCH: usize = 8;

    impl Qwen3Embedder {
        pub fn load(dir: &Path, opts: &Options<'_>) -> Result<Self> {
            let batch = BatchConfig {
                padding: PaddingSide::Left,
                max_len: opts.max_len,
            };
            batch.validate()?;
            let device = device_from(opts.device)?;
            let dtype = if device.is_cpu() {
                tracing::debug!("cpu backend: forcing f32 (accelerate has no bf16/f16 matmul)");
                DType::F32
            } else {
                dtype_from(opts.precision)?
            };

            let config_path = dir.join("config.json");
            let config_text = std::fs::read_to_string(&config_path)
                .map_err(|e| Error::Model(format!("read {}: {e}", config_path.display())))?;
            let config: qwen3::Config = serde_json::from_str(&config_text)
                .map_err(|e| Error::Model(format!("parse {}: {e}", config_path.display())))?;

            let weights = dir.join("model.safetensors");
            if !weights.is_file() {
                return Err(Error::Model(format!(
                    "weights missing: {} (run `ellmephant model fetch --force`)",
                    weights.display()
                )));
            }
            // SAFETY: written with fsync + atomic rename, sha256-verified, so it cannot change under us.
            let mmap = unsafe { MmapedSafetensors::new(&weights) }
                .map_err(|e| candle(e, &format!("mmap {}", weights.display())))?;
            let vb = VarBuilder::from_backend(
                Box::new(ModelPrefixBackend::new(mmap)),
                dtype,
                device.clone(),
            );
            let model = qwen3::Model::new(&config, vb).map_err(|e| candle(e, "build qwen3"))?;

            let tokenizer_path = dir.join("tokenizer.json");
            let tokenizer = Tokenizer::from_file(&tokenizer_path)
                .map_err(|e| Error::Model(format!("load {}: {e}", tokenizer_path.display())))?;

            let instruction = if opts.instruction.trim().is_empty() {
                DEFAULT_INSTRUCTION.to_string()
            } else {
                opts.instruction.trim().to_string()
            };

            Ok(Self {
                model,
                tokenizer,
                device,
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

        fn forward_ids(&self, ids: &[u32]) -> Result<Vec<f32>> {
            let len = ids.len();
            if len == 0 {
                return Err(Error::Config("empty tokenization".into()));
            }
            let input = Tensor::from_vec(ids.to_vec(), (1, len), &self.device)
                .map_err(|e| candle(e, "input tensor"))?;

            let mut model = self.model.clone();
            let hidden = model
                .forward(&input, 0)
                .map_err(|e| candle(e, "qwen3 forward"))?;

            let pooled = hidden
                .narrow(1, len - 1, 1)
                .and_then(|t| t.flatten_all())
                .and_then(|t| t.to_dtype(DType::F32))
                .map_err(|e| candle(e, "pool last token"))?;
            let mut vector: Vec<f32> = pooled.to_vec1().map_err(|e| candle(e, "read vector"))?;
            self.finish_vector(&mut vector)?;
            Ok(vector)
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
                let input = Tensor::from_vec(flat, (batch.len(), width), &self.device)
                    .map_err(|e| candle(e, "input tensor"))?;

                let mut model = self.model.clone();
                let hidden = model
                    .forward(&input, 0)
                    .map_err(|e| candle(e, "qwen3 forward"))?;

                for (row, seq) in batch.iter().enumerate() {
                    let pooled = hidden
                        .narrow(0, row, 1)
                        .and_then(|t| t.narrow(1, seq.len() - 1, 1))
                        .and_then(|t| t.flatten_all())
                        .and_then(|t| t.to_dtype(DType::F32))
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
                .map(|ids| super::chunk_ranges(ids.len(), self.max_len, CHUNK_OVERLAP))
                .collect();
            let total: usize = ranges.iter().map(Vec::len).sum();
            if total == 0 {
                return Err(Error::Config("empty tokenization".into()));
            }
            let sequences: Vec<&[u32]> = ranges
                .iter()
                .enumerate()
                .flat_map(|(ti, rs)| {
                    rs.iter()
                        .map(move |&(start, end)| &tokenized[ti][start..end])
                })
                .collect();
            let vectors = if sequences.len() == 1 {
                vec![self.forward_ids(sequences[0])?]
            } else {
                self.forward_batch(&sequences)?
            };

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
                for &(start, end) in rs {
                    let vector = &vectors[cursor];
                    cursor += 1;
                    let weight = (end - start) as f32;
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

        pub fn instruction(&self) -> &str {
            &self.instruction
        }
    }

    impl Embedder for Qwen3Embedder {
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
            Qwen3Embedder::chunk_document(self, key, title, body)
        }
    }
}

#[cfg(not(feature = "encoder"))]
mod stub {
    use std::path::Path;

    use super::Options;
    use crate::embed::Embedder;
    use crate::error::{Error, Result};

    pub struct Qwen3Embedder {
        dim: usize,
    }

    impl Qwen3Embedder {
        pub fn load(_dir: &Path, opts: &Options<'_>) -> Result<Self> {
            let _ = opts;
            Err(Error::Unsupported(
                "built without the `encoder` feature (rebuild with `--features encoder`)",
            ))
        }

        pub fn instruction(&self) -> &str {
            ""
        }
    }

    impl Embedder for Qwen3Embedder {
        fn dim(&self) -> usize {
            self.dim
        }

        fn model_id(&self) -> &str {
            super::MODEL_ID
        }

        fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Err(Error::Unsupported(
                "built without the `encoder` feature (rebuild with `--features encoder`)",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::chunk_ranges;

    #[test]
    fn short_documents_are_one_chunk() {
        assert_eq!(chunk_ranges(10, 512, 64), vec![(0, 10)]);
        assert_eq!(chunk_ranges(512, 512, 64), vec![(0, 512)]);
    }

    #[test]
    fn long_documents_cover_the_tail_with_overlap() {
        let ranges = chunk_ranges(1200, 512, 64);
        assert_eq!(ranges, vec![(0, 512), (448, 960), (896, 1200)]);
    }

    #[test]
    fn a_window_overlapped_fully_still_advances() {
        assert_eq!(chunk_ranges(3, 2, 2), vec![(0, 2), (1, 3)]);
    }
}
