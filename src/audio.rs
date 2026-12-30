//! アラーム音の再生（専用スレッド）
//!
//! ウィンドウを閉じていても鳴るよう、UI とは別のスレッドで再生する。
//! 再生していない間はオーディオデバイスを開放してリソースを使わない。

use std::io::{BufReader, Cursor};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use rodio::{Decoder, Source};

const BUILTIN_SOUND: &[u8] = include_bytes!("../assets/sounds/default.mp3");
const TEST_LIMIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct PlayRequest {
    /// None なら内蔵音
    pub path: Option<PathBuf>,
    /// 0.0〜1.0
    pub volume: f32,
    /// None なら停止するまで
    pub duration: Option<Duration>,
    pub looped: bool,
    pub fade_in: Duration,
    pub priority: u32,
    /// 鳴っているアラームより優先度が低ければ上書きしない
    pub respect_priority: bool,
    pub channel: String,
    pub test: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AlarmState {
    pub active: bool,
    pub channel: String,
    pub test: bool,
}

enum Cmd {
    Play(PlayRequest),
    Stop,
    Shutdown,
}

#[derive(Clone)]
pub struct AudioHandle {
    tx: Sender<Cmd>,
}

impl AudioHandle {
    pub fn play(&self, req: PlayRequest) {
        let _ = self.tx.send(Cmd::Play(req));
    }
    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }
    pub fn shutdown(&self) {
        let _ = self.tx.send(Cmd::Shutdown);
    }
}

struct Playing {
    _sink: rodio::MixerDeviceSink,
    player: rodio::Player,
    deadline: Option<Instant>,
    priority: u32,
    channel: String,
    test: bool,
}

pub fn spawn(on_state: impl Fn(AlarmState) + Send + 'static) -> AudioHandle {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || run(rx, on_state))
        .expect("spawn audio thread");
    AudioHandle { tx }
}

fn run(rx: Receiver<Cmd>, on_state: impl Fn(AlarmState)) {
    let mut current: Option<Playing> = None;
    loop {
        let timeout = if current.is_some() { Duration::from_millis(250) } else { Duration::from_secs(3600) };
        match rx.recv_timeout(timeout) {
            Ok(Cmd::Play(req)) => {
                if let Some(cur) = &current {
                    if req.respect_priority && !cur.test && !req.test && req.priority > cur.priority {
                        log::info!("alarm for {} skipped (lower priority than {})", req.channel, cur.channel);
                        continue;
                    }
                }
                current = None;
                match start(&req) {
                    Ok(p) => {
                        log::info!("alarm started: {}", if req.test { "(test)" } else { &req.channel });
                        on_state(AlarmState { active: true, channel: p.channel.clone(), test: p.test });
                        current = Some(p);
                    }
                    Err(e) => {
                        log::error!("failed to play alarm: {e}");
                        on_state(AlarmState::default());
                    }
                }
            }
            Ok(Cmd::Stop) => {
                if current.take().is_some() {
                    log::info!("alarm stopped");
                    on_state(AlarmState::default());
                }
            }
            Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }

        if let Some(p) = &current {
            let timed_out = p.deadline.is_some_and(|d| Instant::now() >= d);
            if timed_out || p.player.empty() {
                current = None;
                on_state(AlarmState::default());
            }
        }
    }
}

fn queue<S>(player: &rodio::Player, source: S, req: &PlayRequest)
where
    S: Source + Send + 'static,
{
    if req.looped {
        let s = source.repeat_infinite();
        if req.fade_in.is_zero() { player.append(s) } else { player.append(s.fade_in(req.fade_in)) }
    } else if req.fade_in.is_zero() {
        player.append(source)
    } else {
        player.append(source.fade_in(req.fade_in))
    }
}

fn start(req: &PlayRequest) -> Result<Playing, String> {
    let mut sink = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string())?;
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    player.set_volume(req.volume.clamp(0.0, 1.0));

    let custom = req.path.as_ref().and_then(|p| match std::fs::File::open(p) {
        Ok(f) => match Decoder::try_from(BufReader::new(f)) {
            Ok(d) => Some(d),
            Err(e) => {
                log::warn!("cannot decode {}: {e}; using built-in sound", p.display());
                None
            }
        },
        Err(e) => {
            log::warn!("cannot open {}: {e}; using built-in sound", p.display());
            None
        }
    });
    match custom {
        Some(d) => queue(&player, d, req),
        None => {
            let d = Decoder::try_from(Cursor::new(BUILTIN_SOUND)).map_err(|e| e.to_string())?;
            queue(&player, d, req);
        }
    }

    let limit = if req.test { Some(req.duration.map_or(TEST_LIMIT, |d| d.min(TEST_LIMIT))) } else { req.duration };
    Ok(Playing {
        _sink: sink,
        player,
        deadline: limit.map(|d| Instant::now() + d),
        priority: req.priority,
        channel: req.channel.clone(),
        test: req.test,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_sound_decodes() {
        let d = Decoder::try_from(Cursor::new(BUILTIN_SOUND)).expect("decode builtin mp3");
        assert!(d.sample_rate().get() > 0);
        assert!(d.take(1000).count() == 1000);
    }
}
