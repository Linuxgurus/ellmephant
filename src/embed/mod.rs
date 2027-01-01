pub mod e5;
pub mod projection;
pub mod qwen3;
#[cfg(feature = "encoder")]
pub mod qwen3_gguf;
pub mod tokenize;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::error::{Error, Result};

pub trait Embedder: Send + Sync {
    fn dim(&self) -> usize;
    fn model_id(&self) -> &str;
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;

    fn embed_one(&self, text: &str) -> Result<Vec<f32>> {
        let mut out = self.embed(std::slice::from_ref(&text.to_string()))?;
        out.pop()
            .ok_or_else(|| crate::error::Error::Config("empty embed batch".into()))
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.embed_one(text)
    }

    fn chunk_document(&self, key: &str, title: &str, body: &str) -> Result<Vec<String>> {
        Ok(vec![projection::embed_document(key, title, body)])
    }
}

#[cfg(feature = "encoder")]
pub(crate) const DOC_CHUNK_WINDOW: usize = 384;
#[cfg(feature = "encoder")]
pub(crate) const DOC_CHUNK_OVERLAP: usize = 48;
#[cfg(feature = "encoder")]
pub(crate) const DOC_MIN_TAIL: usize = 24;

#[cfg(feature = "encoder")]
pub(crate) fn chunk_document_with<E, D>(
    key: &str,
    title: &str,
    body: &str,
    encode: E,
    decode: D,
) -> Result<Vec<String>>
where
    E: Fn(&str) -> Result<Vec<u32>>,
    D: Fn(&[u32]) -> Result<String>,
{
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
    let header_len = encode(&header)?.len();
    let max_body = DOC_CHUNK_WINDOW.saturating_sub(header_len).max(32);
    let ids = encode(body)?;
    if ids.len() <= max_body {
        return Ok(vec![format!("{header}{body}")]);
    }
    let stride = max_body.saturating_sub(DOC_CHUNK_OVERLAP).max(1);
    let mut out: Vec<String> = Vec::new();
    let mut start = 0usize;
    while start < ids.len() {
        let end = (start + max_body).min(ids.len());
        let text = decode(&ids[start..end])?;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VecSpec {
    pub model_id: String,
    pub dim: usize,
}

impl VecSpec {
    pub fn new(model_id: impl Into<String>, dim: usize) -> Self {
        Self {
            model_id: model_id.into(),
            dim,
        }
    }

    pub fn of(embedder: &dyn Embedder) -> Self {
        Self::new(embedder.model_id(), embedder.dim())
    }
}

pub fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

#[derive(Debug, Clone)]
pub struct HashEmbedder {
    dim: usize,
}

impl HashEmbedder {
    pub fn new(dim: usize) -> Self {
        Self { dim }
    }

    fn one(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0.0f32; self.dim];
        for token in text.split_whitespace() {
            let mut h = DefaultHasher::new();
            token.to_lowercase().hash(&mut h);
            let idx = (h.finish() as usize) % self.dim;
            v[idx] += 1.0;
        }
        l2_normalize(&mut v);
        v
    }
}

impl Embedder for HashEmbedder {
    fn dim(&self) -> usize {
        self.dim
    }

    fn model_id(&self) -> &str {
        "fake-hash-v1"
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| self.one(t)).collect())
    }
}

pub(crate) fn load_embedder(
    spec: &crate::model::Spec,
    cfg: &crate::config::Config,
) -> Result<Box<dyn Embedder>> {
    let fetcher = crate::model::fetch::UreqFetcher::from_env();
    let dir = crate::model::ensure(spec, &fetcher)?;
    if e5::matches(&cfg.model) {
        let mut opts = e5::Options::new(cfg.dim, &cfg.device, &cfg.precision);
        opts.model_id = &cfg.model;
        return Ok(Box::new(e5::E5Embedder::load(&dir, &opts)?));
    }
    if qwen3::matches(&cfg.model) {
        if !cfg.gguf_file.trim().is_empty() {
            #[cfg(feature = "encoder")]
            {
                let path = dir.join(cfg.gguf_file.trim());
                if !path.is_file() {
                    return Err(Error::Model(format!(
                        "quantized weights missing: {}",
                        path.display()
                    )));
                }
                let id = cfg.vec_model_id();
                let opts = qwen3_gguf::Options::new(&id, cfg.dim, &cfg.device, &cfg.instruction);
                return Ok(Box::new(qwen3_gguf::Qwen3GgufEmbedder::load(&path, &opts)?));
            }
            #[cfg(not(feature = "encoder"))]
            return Err(Error::Unsupported(
                "GGUF weights need the `encoder` feature".into(),
            ));
        }
        let mut opts = qwen3::Options::new(cfg.dim, &cfg.device, &cfg.precision, &cfg.instruction);
        opts.model_id = &cfg.model;
        return Ok(Box::new(qwen3::Qwen3Embedder::load(&dir, &opts)?));
    }
    Err(crate::error::Error::Config(format!(
        "unsupported embedding model {:?}",
        cfg.model
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_is_deterministic_and_normalised() {
        let e = HashEmbedder::new(64);
        let a = e.embed_one("the quick brown fox").unwrap();
        let b = e.embed_one("the quick brown fox").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "norm = {norm}");
    }

    #[test]
    fn different_text_differs() {
        let e = HashEmbedder::new(64);
        assert_ne!(
            e.embed_one("alpha beta").unwrap(),
            e.embed_one("gamma delta").unwrap()
        );
    }

    #[test]
    fn empty_text_is_zero_vector() {
        let e = HashEmbedder::new(8);
        assert_eq!(e.embed_one("").unwrap(), vec![0.0f32; 8]);
    }
}
