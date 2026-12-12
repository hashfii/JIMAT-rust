//! Pemutar audio WAV in-memory memakai `rodio 0.23` pada thread terpisah
//! agar file WAV di disk tidak pernah terkunci oleh OS Windows.

use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

const MAX_AUDIO_BYTES: u64 = 256 * 1024 * 1024; // 256 MB

#[derive(Debug, Clone, Default)]
pub struct AudioPlaybackState {
    pub is_playing: bool,
    pub is_paused: bool,
    pub current_file: Option<PathBuf>,
    pub last_error: Option<String>,
    pub volume: f32,
}

enum AudioCmd {
    Play(PathBuf),
    Pause,
    Resume,
    TogglePause,
    Stop,
    SetVolume(f32),
}

pub struct AudioPlayer {
    tx: Sender<AudioCmd>,
    state: Arc<Mutex<AudioPlaybackState>>,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<AudioCmd>();
        let state = Arc::new(Mutex::new(AudioPlaybackState {
            volume: 1.0,
            ..Default::default()
        }));
        let state_bg = Arc::clone(&state);

        let spawn_res = thread::Builder::new()
            .name("jimat-audio-player".to_string())
            .spawn(move || {
                let mut sink_guard: Option<MixerDeviceSink> = None;
                let mut player: Option<Player> = None;
                let mut volume = 1.0_f32;

                loop {
                    match rx.recv_timeout(std::time::Duration::from_millis(120)) {
                        Ok(cmd) => match cmd {
                            AudioCmd::Play(path) => {
                                if let Some(p) = player.take() {
                                    p.stop();
                                }
                                let bytes = match fs::metadata(&path) {
                                    Ok(meta) if meta.len() > MAX_AUDIO_BYTES => {
                                        if let Ok(mut st) = state_bg.lock() {
                                            st.is_playing = false;
                                            st.is_paused = false;
                                            st.last_error = Some(format!(
                                                "File audio terlalu besar ({:.1} MB, batas 256 MB)",
                                                meta.len() as f64 / (1024.0 * 1024.0)
                                            ));
                                        }
                                        continue;
                                    }
                                    Ok(_) => match fs::read(&path) {
                                        Ok(b) => b,
                                        Err(e) => {
                                            if let Ok(mut st) = state_bg.lock() {
                                                st.is_playing = false;
                                                st.is_paused = false;
                                                st.last_error = Some(format!(
                                                    "Gagal membaca audio {}: {e}",
                                                    path.display()
                                                ));
                                            }
                                            continue;
                                        }
                                    },
                                    Err(e) => {
                                        if let Ok(mut st) = state_bg.lock() {
                                            st.is_playing = false;
                                            st.is_paused = false;
                                            st.last_error = Some(format!(
                                                "Gagal mengakses audio {}: {e}",
                                                path.display()
                                            ));
                                        }
                                        continue;
                                    }
                                };

                                if sink_guard.is_none() {
                                    match DeviceSinkBuilder::open_default_sink() {
                                        Ok(s) => sink_guard = Some(s),
                                        Err(e) => {
                                            if let Ok(mut st) = state_bg.lock() {
                                                st.is_playing = false;
                                                st.is_paused = false;
                                                st.last_error = Some(format!(
                                                    "Device audio tidak tersedia: {e}"
                                                ));
                                            }
                                            continue;
                                        }
                                    }
                                }

                                let Some(ref sink) = sink_guard else {
                                    continue;
                                };
                                match Decoder::new(Cursor::new(bytes)) {
                                    Ok(src) => {
                                        let p = Player::connect_new(sink.mixer());
                                        p.set_volume(volume);
                                        p.append(src);
                                        p.play();
                                        player = Some(p);
                                        if let Ok(mut st) = state_bg.lock() {
                                            st.is_playing = true;
                                            st.is_paused = false;
                                            st.current_file = Some(path);
                                            st.last_error = None;
                                        }
                                    }
                                    Err(e) => {
                                        if let Ok(mut st) = state_bg.lock() {
                                            st.is_playing = false;
                                            st.is_paused = false;
                                            st.last_error = Some(format!(
                                                "Format audio tidak didukung: {e}"
                                            ));
                                        }
                                    }
                                }
                            }
                            AudioCmd::Pause => {
                                if let Some(ref p) = player {
                                    p.pause();
                                    if let Ok(mut st) = state_bg.lock() {
                                        st.is_paused = true;
                                    }
                                }
                            }
                            AudioCmd::Resume => {
                                if let Some(ref p) = player {
                                    p.play();
                                    if let Ok(mut st) = state_bg.lock() {
                                        st.is_paused = false;
                                    }
                                }
                            }
                            AudioCmd::TogglePause => {
                                if let Some(ref p) = player {
                                    if p.is_paused() {
                                        p.play();
                                        if let Ok(mut st) = state_bg.lock() {
                                            st.is_paused = false;
                                        }
                                    } else {
                                        p.pause();
                                        if let Ok(mut st) = state_bg.lock() {
                                            st.is_paused = true;
                                        }
                                    }
                                }
                            }
                            AudioCmd::Stop => {
                                if let Some(p) = player.take() {
                                    p.stop();
                                }
                                if let Ok(mut st) = state_bg.lock() {
                                    st.is_playing = false;
                                    st.is_paused = false;
                                }
                            }
                            AudioCmd::SetVolume(v) => {
                                volume = v.clamp(0.0, 2.0);
                                if let Some(ref p) = player {
                                    p.set_volume(volume);
                                }
                                if let Ok(mut st) = state_bg.lock() {
                                    st.volume = volume;
                                }
                            }
                        },
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Some(ref p) = player
                                && p.empty()
                            {
                                player = None;
                                if let Ok(mut st) = state_bg.lock() {
                                    st.is_playing = false;
                                    st.is_paused = false;
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });

        if let Err(e) = spawn_res
            && let Ok(mut st) = state.lock()
        {
            st.last_error = Some(format!("Gagal memulai thread audio player: {e}"));
        }

        Self { tx, state }
    }

    pub fn play_file(&self, path: &Path) {
        let _ = self.tx.send(AudioCmd::Play(path.to_path_buf()));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(AudioCmd::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(AudioCmd::Resume);
    }

    pub fn toggle_pause(&self) {
        let _ = self.tx.send(AudioCmd::TogglePause);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(AudioCmd::Stop);
    }

    pub fn set_volume(&self, vol: f32) {
        let _ = self.tx.send(AudioCmd::SetVolume(vol));
    }

    pub fn snapshot(&self) -> AudioPlaybackState {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }
}
