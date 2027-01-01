pub const MODEL_ID: &str = "intfloat/multilingual-e5-base";

#[derive(Debug, Clone)]
pub struct Options<'a> {
    pub model_id: &'a str,
    pub dim: usize,
    pub device: &'a str,
    pub precision: &'a str,
    pub max_len: usize,
}

impl<'a> Options<'a> {
    pub fn new(dim: usize, device: &'a str, precision: &'a str) -> Self {
        Self {
            model_id: MODEL_ID,
            dim,
            device,
            precision,
            max_len: crate::embed::tokenize::BatchConfig::default().max_len,
        }
    }
}

pub fn matches(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("multilingual-e5") || model.starts_with("intfloat/e5") || model.contains("/e5-")
}

#[cfg(feature = "encoder")]
pub use real::E5Embedder;

#[cfg(not(feature = "encoder"))]
pub use stub::E5Embedder;

#[cfg(feature = "encoder")]
mod real {
    use std::path::Path;

    use candle_core::{DType, Device, Tensor};
    use candle_nn::VarBuilder;
    use candle_transformers::models::bert::{BertModel, Config as BertConfig};
    use tokenizers::Tokenizer;

    use super::Options;
    use crate::embed::Embedder;
    use crate::embed::l2_normalize;
    use crate::embed::qwen3::chunk_ranges;
    use crate::error::{Error, Result};

    const CHUNK_OVERLAP: usize = 64;
    const FORWARD_BATCH: usize = 8;
    const QUERY_PREFIX: &str = "query: ";
    const PASSAGE_PREFIX: &str = "passage: ";
    const DOC_CHUNK_WINDOW: usize = 384;
    const DOC_CHUNK_OVERLAP: usize = 48;
    const DOC_MIN_TAIL: usize = 24;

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

    pub struct E5Embedder {
        model: BertModel,
        tokenizer: Tokenizer,
        device: Device,
        model_id: String,
        dim: usize,
        max_len: usize,
        cls_id: u32,
        sep_id: u32,
        pad_id: u32,
    }

    impl E5Embedder {
        pub fn load(dir: &Path, opts: &Options<'_>) -> Result<Self> {
            let device = device_from(opts.device)?;
            let dtype = if device.is_cpu() {
                DType::F32
            } else {
                dtype_from(opts.precision)?
            };

            let config_path = dir.join("config.json");
            let config_text = std::fs::read_to_string(&config_path)
                .map_err(|e| Error::Model(format!("read {}: {e}", config_path.display())))?;
            let config: BertConfig = serde_json::from_str(&config_text)
                .map_err(|e| Error::Model(format!("parse {}: {e}", config_path.display())))?;
            let dim = config.hidden_size;
            if dim != opts.dim {
                return Err(Error::Model(format!(
                    "model produces dim {dim} but {} is configured",
                    opts.dim
                )));
            }

            let weights = dir.join("model.safetensors");
            if !weights.is_file() {
                return Err(Error::Model(format!(
                    "weights missing: {} (run `ellmephant model fetch`)",
                    weights.display()
                )));
            }
            let paths = [weights.as_path()];
            let vb = unsafe { VarBuilder::from_mmaped_safetensors(&paths, dtype, &device) }
                .map_err(|e| candle(e, "mmap e5 weights"))?;
            let model = BertModel::load(vb, &config).map_err(|e| candle(e, "build bert"))?;

            let tokenizer_path = dir.join("tokenizer.json");
            let tokenizer = Tokenizer::from_file(&tokenizer_path)
                .map_err(|e| Error::Model(format!("load {}: {e}", tokenizer_path.display())))?;
            let cls_id = tokenizer
                .token_to_id("<s>")
                .or_else(|| tokenizer.token_to_id("[CLS]"))
                .unwrap_or(0);
            let sep_id = tokenizer
                .token_to_id("</s>")
                .or_else(|| tokenizer.token_to_id("[SEP]"))
                .unwrap_or(2);
            let pad_id = config.pad_token_id as u32;

            Ok(Self {
                model,
                tokenizer,
                device,
                model_id: opts.model_id.to_string(),
                dim,
                max_len: opts.max_len,
                cls_id,
                sep_id,
                pad_id,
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

        fn encode_raw(&self, text: &str) -> Result<Vec<u32>> {
            let encoded = self
                .tokenizer
                .encode(text, false)
                .map_err(|e| Error::Config(format!("tokenize: {e}")))?;
            Ok(encoded.get_ids().to_vec())
        }

        fn forward_sequences(&self, sequences: &[Vec<u32>]) -> Result<Vec<Vec<f32>>> {
            let mut out = Vec::with_capacity(sequences.len());
            for batch in sequences.chunks(FORWARD_BATCH) {
                let width = batch.iter().map(Vec::len).max().unwrap_or(0);
                if width == 0 {
                    return Err(Error::Config("empty tokenization".into()));
                }
                let rows = batch.len();
                let mut ids = vec![self.pad_id; rows * width];
                let mut mask = vec![0u32; rows * width];
                for (row, seq) in batch.iter().enumerate() {
                    let start = row * width;
                    ids[start..start + seq.len()].copy_from_slice(seq);
                    mask[start..start + seq.len()].fill(1);
                }
                let input = Tensor::from_vec(ids, (rows, width), &self.device)
                    .map_err(|e| candle(e, "input tensor"))?;
                let mask = Tensor::from_vec(mask, (rows, width), &self.device)
                    .map_err(|e| candle(e, "attention mask"))?;
                let token_type = Tensor::zeros((rows, width), DType::U32, &self.device)
                    .map_err(|e| candle(e, "token type tensor"))?;
                let hidden = self
                    .model
                    .forward(&input, &token_type, Some(&mask))
                    .map_err(|e| candle(e, "bert forward"))?
                    .to_dtype(DType::F32)
                    .map_err(|e| candle(e, "hidden to f32"))?;
                let mask_f = mask
                    .to_dtype(DType::F32)
                    .map_err(|e| candle(e, "mask to f32"))?;
                let denom = mask_f
                    .sum_keepdim(1)
                    .map_err(|e| candle(e, "mask sum"))?
                    .unsqueeze(2)
                    .map_err(|e| candle(e, "mask denom"))?;
                let summed = hidden
                    .broadcast_mul(&mask_f.unsqueeze(2).map_err(|e| candle(e, "mask axis"))?)
                    .map_err(|e| candle(e, "masked hidden"))?
                    .sum_keepdim(1)
                    .map_err(|e| candle(e, "hidden sum"))?;
                let mean = summed
                    .broadcast_div(&denom)
                    .map_err(|e| candle(e, "pool mean"))?
                    .squeeze(1)
                    .map_err(|e| candle(e, "squeeze mean"))?;
                let mut vectors: Vec<Vec<f32>> =
                    mean.to_vec2().map_err(|e| candle(e, "read vectors"))?;
                for vector in &mut vectors {
                    self.finish_vector(vector)?;
                }
                out.extend(vectors);
            }
            Ok(out)
        }

        fn embed_prefixed(&self, texts: &[String], prefix: &str) -> Result<Vec<Vec<f32>>> {
            if texts.is_empty() {
                return Ok(Vec::new());
            }
            let window = self.max_len.saturating_sub(2).max(1);
            let mut sequences: Vec<Vec<u32>> = Vec::new();
            let mut ranges_per_text: Vec<Vec<(usize, usize)>> = Vec::with_capacity(texts.len());
            for text in texts {
                let prefixed = format!("{prefix}{text}");
                let ids = self.encode_raw(&prefixed)?;
                if ids.is_empty() {
                    return Err(Error::Config("empty tokenization".into()));
                }
                let ranges = chunk_ranges(ids.len(), window, CHUNK_OVERLAP);
                for &(start, end) in &ranges {
                    let mut seq = Vec::with_capacity(end - start + 2);
                    seq.push(self.cls_id);
                    seq.extend_from_slice(&ids[start..end]);
                    seq.push(self.sep_id);
                    sequences.push(seq);
                }
                ranges_per_text.push(ranges);
            }

            let vectors = self.forward_sequences(&sequences)?;
            let mut outputs = Vec::with_capacity(texts.len());
            let mut cursor = 0;
            for ranges in ranges_per_text {
                if ranges.len() == 1 {
                    outputs.push(vectors[cursor].clone());
                    cursor += 1;
                    continue;
                }
                let mut sum = vec![0.0f32; self.dim];
                let mut weight_total = 0.0f32;
                for &(start, end) in &ranges {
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

        fn chunk_document(&self, key: &str, title: &str, body: &str) -> Result<Vec<String>> {
            let header = [key.trim(), title.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let header = if header.is_empty() {
                String::new()
            } else {
                format!("{header}\n")
            };
            let header_len = self.encode_raw(&header)?.len();
            let max_body = DOC_CHUNK_WINDOW.saturating_sub(header_len).max(32);
            let ids = self.encode_raw(body)?;
            if ids.len() <= max_body {
                return Ok(vec![format!("{header}{body}")]);
            }
            let stride = max_body.saturating_sub(DOC_CHUNK_OVERLAP).max(1);
            let mut out: Vec<String> = Vec::new();
            let mut start = 0usize;
            while start < ids.len() {
                let end = (start + max_body).min(ids.len());
                let text = self
                    .tokenizer
                    .decode(&ids[start..end], false)
                    .map_err(|e| Error::Config(format!("decode chunk: {e}")))?;
                let text = text.trim();
                if end - start < DOC_MIN_TAIL && !out.is_empty() {
                    if let Some(last) = out.last_mut() {
                        last.push(' ');
                        last.push_str(text);
                    }
                    break;
                }
                out.push(format!("{header}{text}"));
                if end == ids.len() {
                    break;
                }
                start += stride;
            }
            Ok(out)
        }
    }

    impl Embedder for E5Embedder {
        fn dim(&self) -> usize {
            self.dim
        }

        fn model_id(&self) -> &str {
            &self.model_id
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            self.embed_prefixed(texts, PASSAGE_PREFIX)
        }

        fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
            self.embed_prefixed(&[text.to_string()], QUERY_PREFIX)?
                .pop()
                .ok_or_else(|| Error::Config("empty embed batch".into()))
        }

        fn chunk_document(&self, key: &str, title: &str, body: &str) -> Result<Vec<String>> {
            E5Embedder::chunk_document(self, key, title, body)
        }
    }
}

#[cfg(not(feature = "encoder"))]
mod stub {
    use std::path::Path;

    use super::Options;
    use crate::embed::Embedder;
    use crate::error::{Error, Result};

    pub struct E5Embedder {
        dim: usize,
    }

    impl E5Embedder {
        pub fn load(_dir: &Path, _opts: &Options<'_>) -> Result<Self> {
            Err(Error::Unsupported(
                "built without the `encoder` feature (rebuild with `--features encoder`)".into(),
            ))
        }
    }

    impl Embedder for E5Embedder {
        fn dim(&self) -> usize {
            self.dim
        }

        fn model_id(&self) -> &str {
            super::MODEL_ID
        }

        fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Err(Error::Unsupported(
                "built without the `encoder` feature (rebuild with `--features encoder`)".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e5_repos_are_recognised() {
        assert!(matches("intfloat/multilingual-e5-base"));
        assert!(matches("intfloat/multilingual-e5-small"));
        assert!(matches("intfloat/e5-base-v2"));
        assert!(!matches("Qwen/Qwen3-Embedding-0.6B"));
    }
}
