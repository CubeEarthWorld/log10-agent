//! The one thread that owns llama.cpp: models load on first use, one request runs at a time.

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{LlamaChatMessage, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::mpsc;
use tokio::sync::{mpsc as tmpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Chat,
    Embed,
}

pub struct Slot {
    pub name: String,
    pub kind: Kind,
    pub path: PathBuf,
}

/// What a chat stream sends: text as it comes, then how it ended and the token counts.
pub enum Piece {
    Text(String),
    Done {
        finish: &'static str,
        prompt: usize,
        completion: usize,
    },
    Failed(String),
}

/// Embeddings and the tokens they took, or why not.
type Embedded = Result<(Vec<Vec<f32>>, usize), String>;

pub enum Job {
    Embed {
        model: String,
        texts: Vec<String>,
        reply: oneshot::Sender<Embedded>,
    },
    Chat {
        model: String,
        /// (role, content)
        messages: Vec<(String, String)>,
        max_tokens: usize,
        temperature: f32,
        out: tmpsc::Sender<Piece>,
    },
}

/// The context of a chat; prompt and answer must fit.
const CHAT_CTX: u32 = 8192;
/// The longest text an embedding takes (embeddinggemma-2's limit).
const EMBED_CTX: u32 = 8192;

/// Starts the worker and returns where to send jobs. Fails only when llama.cpp cannot start.
pub fn start(slots: Vec<Slot>) -> Result<mpsc::Sender<Job>, String> {
    let mut backend = LlamaBackend::init().map_err(|e| format!("llama.cpp: {e}"))?;
    backend.void_logs();
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("llama".into())
        .spawn(move || {
            let mut loaded: HashMap<String, LlamaModel> = HashMap::new();
            for job in rx {
                match job {
                    Job::Embed {
                        model,
                        texts,
                        reply,
                    } => {
                        let r = with_model(&backend, &slots, &mut loaded, &model, Kind::Embed)
                            .and_then(|m| embed(&backend, m, &texts));
                        drop(reply.send(r));
                    }
                    Job::Chat {
                        model,
                        messages,
                        max_tokens,
                        temperature,
                        out,
                    } => {
                        let r = with_model(&backend, &slots, &mut loaded, &model, Kind::Chat)
                            .and_then(|m| {
                                chat(&backend, m, &messages, max_tokens, temperature, &out)
                            });
                        if let Err(e) = r {
                            drop(out.blocking_send(Piece::Failed(e)));
                        }
                    }
                }
            }
        })
        .map_err(|e| format!("worker thread: {e}"))?;
    Ok(tx)
}

fn with_model<'a>(
    backend: &LlamaBackend,
    slots: &[Slot],
    loaded: &'a mut HashMap<String, LlamaModel>,
    name: &str,
    kind: Kind,
) -> Result<&'a LlamaModel, String> {
    let slot = slots
        .iter()
        .find(|s| s.name == name && s.kind == kind)
        .ok_or_else(|| format!("no {kind:?} model `{name}`"))?;
    if !loaded.contains_key(name) {
        if !slot.path.is_file() {
            return Err(format!("model file for `{name}` is missing"));
        }
        let m = LlamaModel::load_from_file(backend, &slot.path, &LlamaModelParams::default())
            .map_err(|e| format!("loading `{name}`: {e}"))?;
        loaded.insert(name.to_owned(), m);
    }
    loaded
        .get(name)
        .ok_or_else(|| format!("`{name}` not loaded"))
}

/// One vector per text, each from its own pass (the model's own pooling), and the token count.
fn embed(backend: &LlamaBackend, m: &LlamaModel, texts: &[String]) -> Embedded {
    let ctx_size = NonZeroU32::new(EMBED_CTX.min(m.n_ctx_train().max(1)));
    let n = ctx_size.map_or(EMBED_CTX, NonZeroU32::get);
    let params = LlamaContextParams::default()
        .with_n_ctx(ctx_size)
        .with_n_batch(n)
        .with_n_ubatch(n)
        .with_embeddings(true);
    let mut ctx = m.new_context(backend, params).map_err(|e| e.to_string())?;
    let (mut out, mut tokens) = (Vec::with_capacity(texts.len()), 0);
    for t in texts {
        let toks = m.vocab().tokenize(t.as_bytes(), true, false);
        if toks.is_empty() || toks.len() > n as usize {
            return Err(format!("a text of {} tokens (1 to {n})", toks.len()));
        }
        tokens += toks.len();
        let mut batch = LlamaBatch::new(toks.len(), 1);
        for (i, tok) in toks.iter().enumerate() {
            let pos = i32::try_from(i).map_err(|e| e.to_string())?;
            batch
                .add(*tok, pos, &[0], true)
                .map_err(|e| e.to_string())?;
        }
        ctx.clear_kv_cache();
        ctx.decode(&mut batch).map_err(|e| e.to_string())?;
        out.push(
            ctx.embeddings_seq_ith(0)
                .map_err(|e| e.to_string())?
                .to_vec(),
        );
    }
    Ok((out, tokens))
}

fn chat(
    backend: &LlamaBackend,
    m: &LlamaModel,
    messages: &[(String, String)],
    max_tokens: usize,
    temperature: f32,
    out: &tmpsc::Sender<Piece>,
) -> Result<(), String> {
    let tmpl = m
        .chat_template(None)
        .map_err(|e| format!("chat template: {e}"))?;
    let chat: Vec<LlamaChatMessage> = messages
        .iter()
        .map(|(r, c)| LlamaChatMessage::new(r.clone(), c.clone()).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    let prompt = m
        .apply_chat_template(&tmpl, &chat, true)
        .map_err(|e| e.to_string())?;
    let toks = m.vocab().tokenize(prompt.as_bytes(), false, true);
    if toks.is_empty() || toks.len() + max_tokens > CHAT_CTX as usize {
        return Err(format!(
            "{} prompt tokens + {max_tokens} do not fit {CHAT_CTX}",
            toks.len()
        ));
    }
    let params = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(CHAT_CTX));
    let mut ctx = m.new_context(backend, params).map_err(|e| e.to_string())?;
    let mut batch = LlamaBatch::new(toks.len().max(1), 1);
    let last = toks.len() - 1;
    for (i, tok) in toks.iter().enumerate() {
        let pos = i32::try_from(i).map_err(|e| e.to_string())?;
        batch
            .add(*tok, pos, &[0], i == last)
            .map_err(|e| e.to_string())?;
    }
    ctx.decode(&mut batch).map_err(|e| e.to_string())?;
    let mut sampler = if temperature <= 0.0 {
        LlamaSampler::greedy()
    } else {
        LlamaSampler::chain_simple([LlamaSampler::temp(temperature), LlamaSampler::dist(0)])
    };
    let (mut pos, mut produced, mut pending) = (toks.len(), 0, Vec::<u8>::new());
    let mut finish = "length";
    while produced < max_tokens {
        let tok = sampler.sample(&ctx, -1);
        sampler.accept(tok);
        if m.vocab().is_eog(tok) {
            finish = "stop";
            break;
        }
        produced += 1;
        pending.extend(m.vocab().token_to_piece(tok, false, None));
        // Send only whole UTF-8: a character can span tokens.
        let valid = match std::str::from_utf8(&pending) {
            Ok(s) => s.len(),
            Err(e) => e.valid_up_to(),
        };
        if valid > 0 {
            let whole: Vec<u8> = pending.drain(..valid).collect();
            let text = String::from_utf8_lossy(&whole).into_owned();
            if out.blocking_send(Piece::Text(text)).is_err() {
                return Ok(()); // the Host cancelled
            }
        }
        batch.clear();
        let p = i32::try_from(pos).map_err(|e| e.to_string())?;
        batch.add(tok, p, &[0], true).map_err(|e| e.to_string())?;
        ctx.decode(&mut batch).map_err(|e| e.to_string())?;
        pos += 1;
    }
    drop(out.blocking_send(Piece::Done {
        finish,
        prompt: toks.len(),
        completion: produced,
    }));
    Ok(())
}
