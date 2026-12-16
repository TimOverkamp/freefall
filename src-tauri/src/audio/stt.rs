//! SttProvider trait: sherpa_onnx | openai_ws | direct_audio.

use crate::audio::mic::SAMPLE_RATE;
use crate::config::{Stt, SttKind};
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// What an utterance turns into for the brain.
#[derive(Debug, Clone, PartialEq)]
pub enum Utterance {
    Text {
        text: String,
        language: Option<String>,
    },
    /// Raw 16 kHz mono PCM16 WAV for native-audio models (`direct_audio`).
    Audio {
        wav: Vec<u8>,
    },
}

/// Streaming speech-to-text fed with 16 kHz mono f32 speech between VAD boundaries.
pub trait SttProvider: Send {
    fn name(&self) -> &'static str;
    /// Feeds speech; returns the partial transcript when it changed.
    fn accept(&mut self, samples: &[f32]) -> Result<Option<String>>;
    /// Ends the utterance and returns the final result.
    fn finish(&mut self) -> Result<Utterance>;
}

pub fn create(cfg: &Stt) -> Result<Box<dyn SttProvider>> {
    Ok(match cfg.provider {
        SttKind::SherpaOnnx => Box::new(SherpaStt::new(cfg)?),
        SttKind::OpenaiWs => Box::new(OpenaiWsStt::new(&cfg.openai_ws.endpoint, &cfg.openai_ws.model, &cfg.language)),
        SttKind::DirectAudio => Box::new(DirectAudio::default()),
    })
}

/// In-process CPU speech-to-text with sherpa-onnx transducers (encoder/decoder/joiner + tokens.txt).
/// `offline_model_dir` (e.g. Parakeet TDT v3) decodes the whole utterance for the final text and,
/// without a streaming model, re-decodes the growing buffer for live partials. `model_dir`
/// (optional streaming model) drives the partials when set.
pub struct SherpaStt {
    online: Option<(sherpa_onnx::OnlineRecognizer, sherpa_onnx::OnlineStream)>,
    offline: Option<sherpa_onnx::OfflineRecognizer>,
    last: String,
    audio: Vec<f32>,
    partial_at: usize,
}

/// New audio between offline partial re-decodes (1 s).
const PARTIAL_EVERY: usize = SAMPLE_RATE as usize;

/// Picks `<kind>*.onnx` in `dir`, preferring int8 exports.
fn find_model(dir: &Path, kind: &str) -> Result<String> {
    let mut hits: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("sherpa-onnx model folder {} (download it, see docs/setup.md)", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            n.contains(kind) && n.ends_with(".onnx")
        })
        .collect();
    hits.sort_by_key(|p| !p.to_string_lossy().contains("int8"));
    let p = hits.first().with_context(|| format!("no {kind}*.onnx in {}", dir.display()))?;
    Ok(p.to_string_lossy().into_owned())
}

fn online_recognizer(
    dir: &Path,
    num_threads: i32,
) -> Result<(sherpa_onnx::OnlineRecognizer, sherpa_onnx::OnlineStream)> {
    let mut c = sherpa_onnx::OnlineRecognizerConfig::default();
    c.model_config.transducer.encoder = Some(find_model(dir, "encoder")?);
    c.model_config.transducer.decoder = Some(find_model(dir, "decoder")?);
    c.model_config.transducer.joiner = Some(find_model(dir, "joiner")?);
    c.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
    c.model_config.num_threads = num_threads;
    c.enable_endpoint = false; // Silero VAD owns utterance boundaries
    let rec = sherpa_onnx::OnlineRecognizer::create(&c).context("creating sherpa-onnx streaming recognizer")?;
    let stream = rec.create_stream();
    Ok((rec, stream))
}

fn offline_recognizer(dir: &Path, num_threads: i32) -> Result<sherpa_onnx::OfflineRecognizer> {
    let mut c = sherpa_onnx::OfflineRecognizerConfig::default();
    let m = &mut c.model_config;
    m.transducer.encoder = Some(find_model(dir, "encoder")?);
    m.transducer.decoder = Some(find_model(dir, "decoder")?);
    m.transducer.joiner = Some(find_model(dir, "joiner")?);
    m.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
    m.model_type = Some("nemo_transducer".into());
    m.num_threads = num_threads;
    sherpa_onnx::OfflineRecognizer::create(&c)
        .with_context(|| format!("creating offline recognizer from {}", dir.display()))
}

fn decode_offline(rec: &sherpa_onnx::OfflineRecognizer, audio: &[f32]) -> String {
    let s = rec.create_stream();
    s.accept_waveform(SAMPLE_RATE as i32, audio);
    rec.decode(&s);
    s.get_result().map(|r| r.text.trim().to_string()).unwrap_or_default()
}

impl SherpaStt {
    // shortcut: transducer models only; add CTC/paraformer layouts when a user needs them.
    pub fn new(cfg: &Stt) -> Result<Self> {
        let c = &cfg.sherpa_onnx;
        let online = match c.model_dir.as_str() {
            "" => None,
            dir => Some(online_recognizer(Path::new(dir), c.num_threads)?),
        };
        let offline = match c.offline_model_dir.as_str() {
            "" => None,
            dir => Some(offline_recognizer(Path::new(dir), c.num_threads)?),
        };
        if online.is_none() && offline.is_none() {
            bail!("set stt.sherpa_onnx.offline_model_dir and/or model_dir");
        }
        Ok(Self { online, offline, last: String::new(), audio: Vec::new(), partial_at: 0 })
    }
}

fn decode_online(rec: &sherpa_onnx::OnlineRecognizer, stream: &sherpa_onnx::OnlineStream) -> String {
    while rec.is_ready(stream) {
        rec.decode(stream);
    }
    rec.get_result(stream).map(|r| r.text.trim().to_string()).unwrap_or_default()
}

impl SttProvider for SherpaStt {
    fn name(&self) -> &'static str {
        "sherpa_onnx"
    }

    fn accept(&mut self, samples: &[f32]) -> Result<Option<String>> {
        if self.offline.is_some() {
            self.audio.extend_from_slice(samples);
        }
        let text = if let Some((rec, stream)) = &self.online {
            stream.accept_waveform(SAMPLE_RATE as i32, samples);
            decode_online(rec, stream)
        } else if let Some(off) = &self.offline
            && self.audio.len() - self.partial_at >= PARTIAL_EVERY
        {
            self.partial_at = self.audio.len();
            decode_offline(off, &self.audio)
        } else {
            return Ok(None);
        };
        Ok((text != self.last).then(|| {
            self.last = text.clone();
            text
        }))
    }

    fn finish(&mut self) -> Result<Utterance> {
        let mut text = String::new();
        if let Some((rec, stream)) = &mut self.online {
            // Tail padding flushes the last frames out of the streaming encoder.
            stream.accept_waveform(SAMPLE_RATE as i32, &vec![0.0; SAMPLE_RATE as usize * 3 / 10]);
            stream.input_finished();
            text = decode_online(rec, stream);
            *stream = rec.create_stream();
        }
        let audio = std::mem::take(&mut self.audio);
        self.partial_at = 0;
        self.last.clear();
        if let Some(off) = &self.offline {
            // Keep the streaming text if the offline pass comes back empty.
            let full = decode_offline(off, &audio);
            if !full.is_empty() {
                text = full;
            }
        }
        Ok(Utterance::Text { text, language: None })
    }
}

/// OpenAI-style realtime transcription over WebSocket (e.g. Voxtral Realtime behind llama-server or vLLM).
/// Sends 16 kHz PCM16 `input_audio_buffer.append` chunks, `commit` at the end, and reads
/// `*.delta` / `*.completed|*.done` events. One connection per utterance.
pub struct OpenaiWsStt {
    endpoint: String,
    model: String,
    language: String,
    ws: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
    partial: String,
    pub final_timeout: Duration,
}

#[derive(Debug, PartialEq)]
enum WsEvent {
    Delta(String),
    Final(String),
    Error(String),
    Other,
}

fn parse_ws_event(text: &str) -> WsEvent {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return WsEvent::Other };
    let ty = v["type"].as_str().unwrap_or("");
    let s = |k: &str| v[k].as_str().map(str::to_string);
    if ty.contains("error") {
        let msg = v["error"]["message"].as_str().map(str::to_string).or_else(|| s("message"));
        WsEvent::Error(msg.unwrap_or_else(|| text.to_string()))
    } else if ty.ends_with(".delta") {
        s("delta").map_or(WsEvent::Other, WsEvent::Delta)
    } else if ty.ends_with(".completed") || ty.ends_with(".done") {
        s("transcript").or_else(|| s("text")).map_or(WsEvent::Other, WsEvent::Final)
    } else {
        WsEvent::Other
    }
}

fn pcm16_le(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes()).collect()
}

impl OpenaiWsStt {
    pub fn new(endpoint: &str, model: &str, language: &str) -> Self {
        Self {
            endpoint: endpoint.into(),
            model: model.into(),
            language: language.into(),
            ws: None,
            partial: String::new(),
            final_timeout: Duration::from_secs(15),
        }
    }

    /// Connects lazily, once per utterance.
    fn connect(&mut self) -> Result<()> {
        if self.ws.is_none() {
            // shortcut: plain ws:// only (local servers); enable a tungstenite TLS feature for wss://.
            let (mut ws, _) =
                tungstenite::connect(&self.endpoint).with_context(|| format!("connecting {}", self.endpoint))?;
            let mut session = json!({ "model": self.model });
            if self.language != "auto" {
                session["language"] = json!(self.language);
            }
            ws.send(Message::text(json!({ "type": "session.update", "session": session }).to_string()))?;
            self.ws = Some(ws);
        }
        Ok(())
    }

    fn set_read_timeout(ws: &WebSocket<MaybeTlsStream<TcpStream>>, t: Duration) -> Result<()> {
        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(t))?;
        }
        Ok(())
    }

    /// Reads one event, or `None` when the read timed out.
    fn read(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> Result<Option<WsEvent>> {
        match ws.read() {
            Ok(Message::Text(t)) => Ok(Some(parse_ws_event(&t))),
            Ok(_) => Ok(Some(WsEvent::Other)),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl SttProvider for OpenaiWsStt {
    fn name(&self) -> &'static str {
        "openai_ws"
    }

    fn accept(&mut self, samples: &[f32]) -> Result<Option<String>> {
        let audio = base64::engine::general_purpose::STANDARD.encode(pcm16_le(samples));
        self.connect()?;
        let ws = self.ws.as_mut().expect("connected");
        ws.send(Message::text(json!({ "type": "input_audio_buffer.append", "audio": audio }).to_string()))?;
        Self::set_read_timeout(ws, Duration::from_millis(1))?;
        let mut changed = false;
        while let Some(ev) = Self::read(ws)? {
            match ev {
                WsEvent::Delta(d) => {
                    self.partial.push_str(&d);
                    changed = true;
                }
                WsEvent::Error(e) => bail!("realtime STT error: {e}"),
                _ => {}
            }
        }
        Ok(changed.then(|| self.partial.clone()))
    }

    fn finish(&mut self) -> Result<Utterance> {
        self.connect()?;
        // Taking both out means every exit path, errors included, starts the next utterance clean.
        let mut ws = self.ws.take().expect("connected");
        let mut partial = std::mem::take(&mut self.partial);
        ws.send(Message::text(json!({ "type": "input_audio_buffer.commit", "final": true }).to_string()))?;
        Self::set_read_timeout(&ws, Duration::from_millis(100))?;
        let deadline = Instant::now() + self.final_timeout;
        let mut text = None;
        while text.is_none() && Instant::now() < deadline {
            match Self::read(&mut ws)? {
                Some(WsEvent::Final(t)) => text = Some(t),
                Some(WsEvent::Delta(d)) => partial.push_str(&d),
                Some(WsEvent::Error(e)) => bail!("realtime STT error: {e}"),
                _ => {}
            }
        }
        let _ = ws.close(None);
        let text = text.unwrap_or(partial); // timed out: keep what streamed in
        Ok(Utterance::Text { text: text.trim().to_string(), language: None })
    }
}

/// Skips transcription and hands the utterance audio to a native-audio brain profile.
#[derive(Default)]
pub struct DirectAudio(Vec<f32>);

impl SttProvider for DirectAudio {
    fn name(&self) -> &'static str {
        "direct_audio"
    }

    fn accept(&mut self, samples: &[f32]) -> Result<Option<String>> {
        self.0.extend_from_slice(samples);
        Ok(None)
    }

    fn finish(&mut self) -> Result<Utterance> {
        Ok(Utterance::Audio { wav: wav_pcm16(&std::mem::take(&mut self.0)) })
    }
}

/// 16 kHz mono PCM16 RIFF/WAV.
pub fn wav_pcm16(samples: &[f32]) -> Vec<u8> {
    let data = pcm16_le(samples);
    let mut w = Vec::with_capacity(44 + data.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    w.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    w.extend_from_slice(&2u16.to_le_bytes()); // block align
    w.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(data.len() as u32).to_le_bytes());
    w.extend_from_slice(&data);
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_realtime_event_families() {
        assert_eq!(parse_ws_event(r#"{"type":"transcription.delta","delta":"hel"}"#), WsEvent::Delta("hel".into()));
        assert_eq!(
            parse_ws_event(r#"{"type":"conversation.item.input_audio_transcription.delta","delta":"lo"}"#),
            WsEvent::Delta("lo".into())
        );
        assert_eq!(parse_ws_event(r#"{"type":"transcription.done","text":"hello"}"#), WsEvent::Final("hello".into()));
        assert_eq!(
            parse_ws_event(r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"hi"}"#),
            WsEvent::Final("hi".into())
        );
        assert_eq!(parse_ws_event(r#"{"type":"error","error":{"message":"bad"}}"#), WsEvent::Error("bad".into()));
        assert_eq!(parse_ws_event("not json"), WsEvent::Other);
    }

    #[test]
    fn wav_header_and_direct_audio() {
        let mut d = DirectAudio::default();
        assert_eq!(d.accept(&[0.5, -1.0, 2.0]).unwrap(), None);
        let Utterance::Audio { wav } = d.finish().unwrap() else { panic!() };
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6);
        assert_eq!(i16::from_le_bytes([wav[44], wav[45]]), 16383);
        assert_eq!(i16::from_le_bytes([wav[48], wav[49]]), i16::MAX); // clamped
        assert!(matches!(d.finish().unwrap(), Utterance::Audio { wav } if wav.len() == 44));
    }

    #[test]
    fn openai_ws_round_trip_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(tcp).unwrap();
            let mut seen = Vec::new();
            loop {
                let msg = ws.read().unwrap();
                let Message::Text(t) = msg else { continue };
                let v: Value = serde_json::from_str(&t).unwrap();
                let ty = v["type"].as_str().unwrap().to_string();
                if ty == "input_audio_buffer.append" {
                    let pcm = base64::engine::general_purpose::STANDARD.decode(v["audio"].as_str().unwrap()).unwrap();
                    assert_eq!(pcm.len(), 8); // 4 samples × 2 bytes
                    ws.send(Message::text(r#"{"type":"transcription.delta","delta":"open "}"#)).unwrap();
                }
                if ty == "input_audio_buffer.commit" {
                    ws.send(Message::text(r#"{"type":"transcription.done","text":"open notepad"}"#)).unwrap();
                }
                seen.push(ty.clone());
                if ty == "input_audio_buffer.commit" {
                    return (seen, v["session"].clone());
                }
            }
        });

        let mut stt = OpenaiWsStt::new(&format!("ws://127.0.0.1:{port}/v1/realtime"), "voxtral", "auto");
        let mut partial = None;
        for _ in 0..50 {
            if let Some(p) = stt.accept(&[0.0; 4]).unwrap() {
                partial = Some(p);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(partial.as_deref(), Some("open "));
        assert_eq!(stt.finish().unwrap(), Utterance::Text { text: "open notepad".into(), language: None });
        let (seen, _) = server.join().unwrap();
        assert_eq!(seen.first().map(String::as_str), Some("session.update"));
        assert_eq!(seen.last().map(String::as_str), Some("input_audio_buffer.commit"));
    }

    #[test]
    fn sherpa_reports_missing_models_clearly() {
        let mut cfg = crate::config::Config::parse(crate::config::EXAMPLE).unwrap().stt;
        cfg.sherpa_onnx.offline_model_dir = "/nonexistent/model".into();
        let err = format!("{:#}", create(&cfg).err().unwrap());
        assert!(err.contains("/nonexistent/model") && err.contains("docs/setup.md"), "{err}");
        cfg.sherpa_onnx.offline_model_dir.clear();
        let err = create(&cfg).err().unwrap().to_string();
        assert!(err.contains("offline_model_dir"), "{err}");
    }
}
