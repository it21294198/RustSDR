use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering},
    mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError},
};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use eframe::egui;

use rustsdr_analysis::{
    BAND_PRESETS, FrequencyBookmark, FrequencyScanner, IqAnalysis, PeakDetectionConfig,
    SUPPORTED_FFT_SIZES, ScanConfig, SignalPeak, SpectrumAverager, analyze_iq_u8, detect_peaks,
    is_supported_fft_size, load_bookmarks, save_bookmarks, spectrum_metrics,
};
use rustsdr_core::{ReceiverConfig, ReceiverState, SdrDeviceInfo};
use rustsdr_dsp::{
    AmBandwidth, AmDemodulator, AmDetectionMode, NfmBandwidth, NfmDemodulator, Spectrum,
    SpectrumProcessor, SsbBandwidth, SsbDemodulator, SsbSideband, WfmDemodulator,
};
use rustsdr_hardware::{IqStream, RsRtlBackend, SdrBackend};
use rustsdr_recording::{
    IqRecordingMetadata, IqRecordingReader, IqRecordingWriter, RealtimeIqPlayback,
};

const FFT_SIZE: usize = 65_536;

const WATERFALL_WIDTH: usize = 512;
const DEFAULT_WATERFALL_SECONDS: f32 = 5.0;
const MIN_TUNABLE_FREQUENCY_HZ: u64 = 25_000_000;
const MAX_TUNABLE_FREQUENCY_HZ: u64 = 1_760_000_000;
const WATERFALL_SECONDS_OPTIONS: [f32; 4] = [2.0, 5.0, 10.0, 20.0];

const FM_AUDIO_SAMPLE_RATE: u32 = 48_000;
const MAX_AUDIO_QUEUE_SAMPLES: usize = 96_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaterfallPalette {
    Classic,
    Thermal,
    Grayscale,
}

impl WaterfallPalette {
    fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Thermal => "Thermal",
            Self::Grayscale => "Grayscale",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemodulationMode {
    Wfm,
    Nfm,
    Am,
    SsbUsb,
    SsbLsb,
    Cw,
}

impl DemodulationMode {
    fn label(self) -> &'static str {
        match self {
            Self::Wfm => "WFM",
            Self::Nfm => "NFM",
            Self::Am => "AM",
            Self::SsbUsb => "SSB-USB",
            Self::SsbLsb => "SSB-LSB",
            Self::Cw => "CW",
        }
    }
}

enum StreamMessage {
    Spectrum(Spectrum, IqAnalysis),
    ScanSignal(SignalPeak),
    ScanStopped,
    Tuned(u64),
    Error(String),
    Recording(bool),
    Stopped,
}

enum ReceiverCommand {
    Tune(u64),
    StartScan(ScanConfig),
    StopScan,
    StartRecording(String),
    StopRecording,
    SetPlaybackSpeed(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiverSourceMode {
    Hardware,
    Recording,
}

enum IqInput {
    Hardware(Box<dyn IqStream>),
    Recording(RealtimeIqPlayback<BufReader<File>>),
}

impl IqInput {
    fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        match self {
            Self::Hardware(stream) => stream.read_chunk(),
            Self::Recording(playback) => playback.read_chunk().map_err(|e| e.to_string()),
        }
    }

    fn tune(&mut self, frequency_hz: u64) -> Result<(), String> {
        match self {
            Self::Hardware(stream) => stream.tune(frequency_hz),
            Self::Recording(_) => Err(
                "Tuning a recording is not supported; use the recorded centre frequency.".into(),
            ),
        }
    }

    fn set_playback_speed(&mut self, speed: f64) -> Result<(), String> {
        match self {
            Self::Hardware(_) => Ok(()),
            Self::Recording(playback) => playback.set_speed(speed).map_err(|e| e.to_string()),
        }
    }

    fn is_recording_file(&self) -> bool {
        matches!(self, Self::Recording(_))
    }

    fn stop(&mut self) {
        if let Self::Hardware(stream) = self {
            stream.stop();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelFilterEdge {
    Low,
    High,
}

#[derive(Debug, Clone)]
struct FrequencyMarker {
    frequency_hz: u64,
    label: String,
}

struct RustSdrApp {
    backend: Arc<dyn SdrBackend>,
    config: ReceiverConfig,
    state: ReceiverState,
    source_mode: ReceiverSourceMode,
    playback_path: String,
    recording_path: String,
    playback_speed: f64,
    recording_active: bool,
    demodulation_mode: DemodulationMode,
    nfm_bandwidth: NfmBandwidth,
    am_bandwidth: AmBandwidth,
    ssb_bandwidth: SsbBandwidth,

    devices: Vec<SdrDeviceInfo>,
    selected_device: Option<String>,
    scanning: bool,
    scan_receiver: Option<Receiver<Result<Vec<SdrDeviceInfo>, String>>>,

    spectrum: Option<Spectrum>,
    iq_analysis: Option<IqAnalysis>,
    peak_hold: Vec<f32>,
    fft_size: usize,
    fft_size_shared: Arc<AtomicUsize>,
    fft_averages: usize,
    fft_averages_shared: Arc<AtomicUsize>,
    peak_threshold_dbfs: f32,
    detected_peaks: Vec<SignalPeak>,
    bookmarks: Vec<FrequencyBookmark>,
    bookmark_name: String,
    scanner_active: bool,
    scan_start_hz: u64,
    scan_end_hz: u64,
    scan_step_hz: u64,
    scan_dwell_ms: u32,
    scan_threshold_dbfs: f32,
    scan_results: Vec<SignalPeak>,
    selected_band_preset: usize,
    min_dbfs: f32,
    max_dbfs: f32,
    zoom_factor: f32,
    pan_position: f32,
    tune_step_hz: u64,
    waterfall_seconds: f32,
    waterfall_height: usize,
    spectrum_plot_height: f32,
    waterfall_plot_height: f32,
    hardware_panel_width: f32,
    waterfall_palette: WaterfallPalette,
    waterfall_levels: Vec<f32>,
    waterfall_pixels: Vec<egui::Color32>,
    waterfall_texture: Option<egui::TextureHandle>,
    waterfall_render_min_dbfs: f32,
    waterfall_render_max_dbfs: f32,
    stream_receiver: Option<Receiver<StreamMessage>>,
    tune_sender: Option<Sender<ReceiverCommand>>,
    stop_flag: Option<Arc<AtomicBool>>,
    cursor_frequency_hz: Option<u64>,
    frequency_markers: Vec<FrequencyMarker>,
    marker_counter: u32,

    // Mono WFM audio is produced by the receiver worker and consumed by CPAL.
    audio_enabled: Arc<AtomicBool>,
    audio_queue: Arc<Mutex<VecDeque<f32>>>,
    audio_stream: Option<cpal::Stream>,
    audio_output_sample_rate: u32,
    // Shared with the receiver worker so BFO changes take effect live.
    bfo_frequency_hz: Arc<AtomicI32>,
    ssb_agc_enabled: Arc<AtomicBool>,
    am_agc_enabled: Arc<AtomicBool>,
    am_sync_detection_enabled: Arc<AtomicBool>,
    audio_squelch_enabled: Arc<AtomicBool>,
    audio_squelch_threshold_dbfs: Arc<AtomicI32>,
    rf_squelch_enabled: Arc<AtomicBool>,
    rf_squelch_threshold_dbfs: Arc<AtomicI32>,
    channel_level_dbfs_x10: Arc<AtomicI32>,
    afc_enabled: Arc<AtomicBool>,
    afc_offset_hz: Arc<AtomicI32>,
    // Optional experimental RF channel filter. Off by default for A/B testing.
    channel_filter_enabled: Arc<AtomicBool>,
    channel_filter_low_hz: Arc<AtomicI32>,
    channel_filter_high_hz: Arc<AtomicI32>,
    channel_filter_drag_edge: Option<ChannelFilterEdge>,

    error: Option<String>,
}

impl RustSdrApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());

        Self {
            backend: Arc::new(RsRtlBackend),
            config: ReceiverConfig::default(),
            state: ReceiverState::Disconnected,
            source_mode: ReceiverSourceMode::Hardware,
            playback_path: String::new(),
            recording_path: "capture.rsdr".to_string(),
            playback_speed: 1.0,
            recording_active: false,
            demodulation_mode: DemodulationMode::Wfm,
            nfm_bandwidth: NfmBandwidth::Khz12_5,
            am_bandwidth: AmBandwidth::Khz10,
            ssb_bandwidth: SsbBandwidth::Khz3_0,

            devices: Vec::new(),
            selected_device: None,
            scanning: false,
            scan_receiver: None,

            spectrum: None,
            iq_analysis: None,
            peak_hold: Vec::new(),
            fft_size: FFT_SIZE,
            fft_size_shared: Arc::new(AtomicUsize::new(FFT_SIZE)),
            fft_averages: 1,
            fft_averages_shared: Arc::new(AtomicUsize::new(1)),
            peak_threshold_dbfs: -70.0,
            detected_peaks: Vec::new(),
            bookmarks: load_bookmarks(&bookmark_file_path()).unwrap_or_default(),
            bookmark_name: "My station".to_string(),
            scanner_active: false,
            scan_start_hz: 88_000_000,
            scan_end_hz: 108_000_000,
            scan_step_hz: 100_000,
            scan_dwell_ms: 500,
            scan_threshold_dbfs: -60.0,
            scan_results: Vec::new(),
            selected_band_preset: usize::MAX,
            min_dbfs: -100.0,
            max_dbfs: 0.0,
            zoom_factor: 1.0,
            pan_position: 0.0,
            tune_step_hz: 100_000,
            waterfall_seconds: DEFAULT_WATERFALL_SECONDS,
            waterfall_height: 183,
            spectrum_plot_height: 300.0,
            waterfall_plot_height: 260.0,
            hardware_panel_width: 340.0,
            waterfall_palette: WaterfallPalette::Classic,
            waterfall_levels: vec![-160.0; WATERFALL_WIDTH * 183],
            waterfall_pixels: vec![egui::Color32::BLACK; WATERFALL_WIDTH * 183],
            waterfall_texture: None,
            waterfall_render_min_dbfs: f32::NAN,
            waterfall_render_max_dbfs: f32::NAN,
            stream_receiver: None,
            tune_sender: None,
            stop_flag: None,
            cursor_frequency_hz: None,
            frequency_markers: Vec::new(),
            marker_counter: 0,

            audio_enabled: Arc::new(AtomicBool::new(false)),
            audio_queue: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_AUDIO_QUEUE_SAMPLES))),
            audio_stream: None,
            audio_output_sample_rate: FM_AUDIO_SAMPLE_RATE,
            bfo_frequency_hz: Arc::new(AtomicI32::new(0)),
            ssb_agc_enabled: Arc::new(AtomicBool::new(true)),
            am_agc_enabled: Arc::new(AtomicBool::new(true)),
            am_sync_detection_enabled: Arc::new(AtomicBool::new(false)),
            audio_squelch_enabled: Arc::new(AtomicBool::new(false)),
            audio_squelch_threshold_dbfs: Arc::new(AtomicI32::new(-50)),
            rf_squelch_enabled: Arc::new(AtomicBool::new(false)),
            rf_squelch_threshold_dbfs: Arc::new(AtomicI32::new(-90)),
            channel_level_dbfs_x10: Arc::new(AtomicI32::new(-1200)),
            afc_enabled: Arc::new(AtomicBool::new(false)),
            afc_offset_hz: Arc::new(AtomicI32::new(0)),
            channel_filter_enabled: Arc::new(AtomicBool::new(false)),
            channel_filter_low_hz: Arc::new(AtomicI32::new(-100_000)),
            channel_filter_high_hz: Arc::new(AtomicI32::new(100_000)),
            channel_filter_drag_edge: None,

            error: None,
        }
    }

    // ---------------------------------------------------------
    // DEVICE DISCOVERY
    // ---------------------------------------------------------

    fn scan_devices(&mut self, ctx: egui::Context) {
        if self.scanning || self.state == ReceiverState::Running {
            return;
        }

        let (tx, rx) = mpsc::channel();
        let backend = Arc::clone(&self.backend);

        self.scanning = true;
        self.error = None;
        self.scan_receiver = Some(rx);

        std::thread::spawn(move || {
            let result = backend.discover_devices();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll_device_scan(&mut self) {
        let result = self
            .scan_receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());

        if let Some(result) = result {
            self.scanning = false;
            self.scan_receiver = None;

            match result {
                Ok(devices) => {
                    self.devices = devices;

                    if !self
                        .devices
                        .iter()
                        .any(|device| Some(&device.id) == self.selected_device.as_ref())
                    {
                        self.selected_device = self.devices.first().map(|device| device.id.clone());
                    }

                    if self.devices.is_empty() {
                        self.error = Some("No supported RTL-SDR devices found.".to_string());
                    }
                }
                Err(error) => {
                    self.error = Some(error);
                }
            }
        }
    }

    // ---------------------------------------------------------
    // START / STOP RECEIVER
    // ---------------------------------------------------------

    fn start_receiver(&mut self, ctx: egui::Context) {
        if self.state == ReceiverState::Running {
            return;
        }

        let (device_index, playback_path, device_name) = match self.source_mode {
            ReceiverSourceMode::Hardware => {
                let Some(selected_id) = self.selected_device.as_ref() else {
                    self.error = Some("Select an RTL-SDR device first.".to_string());
                    return;
                };
                let Some(device) = self.devices.iter().find(|device| &device.id == selected_id)
                else {
                    self.error = Some("Selected device is no longer available.".to_string());
                    return;
                };
                (Some(device.index), None, Some(device.name.clone()))
            }
            ReceiverSourceMode::Recording => {
                if self.playback_path.trim().is_empty() {
                    self.error = Some("Enter a .rsdr recording path first.".to_string());
                    return;
                }
                let reader = match IqRecordingReader::open(self.playback_path.trim()) {
                    Ok(reader) => reader,
                    Err(error) => {
                        self.error = Some(format!("Could not open recording: {error}"));
                        return;
                    }
                };
                let metadata = reader.metadata().clone();
                self.config.center_frequency.0 = metadata.center_frequency_hz;
                self.config.sample_rate.0 = metadata.sample_rate_hz;
                self.config.gain_db = metadata.gain_db;
                (
                    None,
                    Some(self.playback_path.clone()),
                    Some("RustSDR recording".to_string()),
                )
            }
        };

        let config = self.config;
        let demodulation_mode = self.demodulation_mode;
        let nfm_bandwidth = self.nfm_bandwidth;
        let am_bandwidth = self.am_bandwidth;
        let ssb_bandwidth = if demodulation_mode == DemodulationMode::Cw {
            SsbBandwidth::CwNarrow
        } else {
            self.ssb_bandwidth
        };
        let backend = Arc::clone(&self.backend);
        let source_mode = self.source_mode;
        let playback_speed = self.playback_speed;
        let audio_enabled = Arc::clone(&self.audio_enabled);
        let audio_queue = Arc::clone(&self.audio_queue);
        let bfo_frequency_hz = Arc::clone(&self.bfo_frequency_hz);
        let ssb_agc_enabled = Arc::clone(&self.ssb_agc_enabled);
        let am_agc_enabled = Arc::clone(&self.am_agc_enabled);
        let am_sync_detection_enabled = Arc::clone(&self.am_sync_detection_enabled);
        let audio_squelch_enabled = Arc::clone(&self.audio_squelch_enabled);
        let audio_squelch_threshold_dbfs = Arc::clone(&self.audio_squelch_threshold_dbfs);
        let rf_squelch_enabled = Arc::clone(&self.rf_squelch_enabled);
        let rf_squelch_threshold_dbfs = Arc::clone(&self.rf_squelch_threshold_dbfs);
        let channel_level_dbfs_x10 = Arc::clone(&self.channel_level_dbfs_x10);
        let afc_enabled = Arc::clone(&self.afc_enabled);
        let afc_offset_hz = Arc::clone(&self.afc_offset_hz);
        let channel_filter_enabled = Arc::clone(&self.channel_filter_enabled);
        let channel_filter_low_hz = Arc::clone(&self.channel_filter_low_hz);
        let channel_filter_high_hz = Arc::clone(&self.channel_filter_high_hz);
        let fft_size_shared = Arc::clone(&self.fft_size_shared);
        let fft_averages_shared = Arc::clone(&self.fft_averages_shared);
        self.bfo_frequency_hz.store(0, Ordering::Relaxed);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);

        // A bounded channel prevents an unlimited backlog of old spectrum frames.
        let (tx, rx) = mpsc::sync_channel::<StreamMessage>(2);
        let (command_tx, command_rx) = mpsc::channel::<ReceiverCommand>();

        self.error = None;
        self.spectrum = None;
        self.iq_analysis = None;
        self.detected_peaks.clear();
        self.scan_results.clear();
        self.scanner_active = false;
        self.peak_hold.clear();
        self.channel_level_dbfs_x10.store(-1200, Ordering::Relaxed);
        self.afc_offset_hz.store(0, Ordering::Relaxed);
        self.state = ReceiverState::Running;
        self.stop_flag = Some(stop_flag);
        self.stream_receiver = Some(rx);
        self.tune_sender = Some(command_tx);

        std::thread::spawn(move || {
            let result = run_receiver(
                backend.as_ref(),
                device_index,
                playback_path,
                device_name,
                source_mode,
                playback_speed,
                config,
                demodulation_mode,
                nfm_bandwidth,
                am_bandwidth,
                ssb_bandwidth,
                worker_stop,
                command_rx,
                audio_enabled,
                audio_queue,
                bfo_frequency_hz,
                ssb_agc_enabled,
                am_agc_enabled,
                am_sync_detection_enabled,
                audio_squelch_enabled,
                audio_squelch_threshold_dbfs,
                rf_squelch_enabled,
                rf_squelch_threshold_dbfs,
                channel_level_dbfs_x10,
                afc_enabled,
                afc_offset_hz,
                channel_filter_enabled,
                channel_filter_low_hz,
                channel_filter_high_hz,
                fft_size_shared,
                fft_averages_shared,
                &tx,
            );

            if let Err(error) = result {
                let _ = tx.send(StreamMessage::Error(error));
            }

            let _ = tx.send(StreamMessage::Stopped);
            ctx.request_repaint();
        });
    }

    fn add_current_bookmark(&mut self) {
        match FrequencyBookmark::new(self.bookmark_name.clone(), self.config.center_frequency.0) {
            Ok(mut bookmark) => {
                bookmark.mode = self.demodulation_mode.label().to_string();
                if let Some(existing) = self
                    .bookmarks
                    .iter_mut()
                    .find(|b| b.frequency_hz == bookmark.frequency_hz)
                {
                    *existing = bookmark;
                } else {
                    self.bookmarks.push(bookmark);
                }
                if let Err(error) = save_bookmarks(&bookmark_file_path(), &self.bookmarks) {
                    self.error = Some(error);
                }
            }
            Err(error) => self.error = Some(error),
        }
    }
    fn remove_bookmark(&mut self, index: usize) {
        if index < self.bookmarks.len() {
            self.bookmarks.remove(index);
            if let Err(error) = save_bookmarks(&bookmark_file_path(), &self.bookmarks) {
                self.error = Some(error);
            }
        }
    }
    fn start_frequency_scan(&mut self) {
        if self.state != ReceiverState::Running {
            self.error = Some("Start the hardware receiver before scanning.".into());
            return;
        }
        if self.source_mode != ReceiverSourceMode::Hardware || self.recording_active {
            self.error = Some(
                "Frequency scanning is available only on live hardware when not recording.".into(),
            );
            return;
        }
        let config = ScanConfig {
            start_hz: self.scan_start_hz,
            end_hz: self.scan_end_hz,
            step_hz: self.scan_step_hz,
            dwell_ms: self.scan_dwell_ms,
            threshold_dbfs: self.scan_threshold_dbfs,
        };
        if let Err(error) = config.validate() {
            self.error = Some(error);
            return;
        }
        self.stop_audio();
        self.afc_enabled.store(false, Ordering::Relaxed);
        if let Some(sender) = &self.tune_sender {
            if let Err(error) = sender.send(ReceiverCommand::StartScan(config)) {
                self.error = Some(format!("Could not start scanner: {error}"));
            } else {
                self.scanner_active = true;
                self.scan_results.clear();
            }
        }
    }
    fn stop_frequency_scan(&mut self) {
        if let Some(sender) = &self.tune_sender {
            let _ = sender.send(ReceiverCommand::StopScan);
        }
        self.scanner_active = false;
    }

    fn load_recording(&mut self) {
        match IqRecordingReader::open(self.playback_path.trim()) {
            Ok(reader) => {
                let metadata = reader.metadata().clone();
                self.config.center_frequency.0 = metadata.center_frequency_hz;
                self.config.sample_rate.0 = metadata.sample_rate_hz;
                self.config.gain_db = metadata.gain_db;
                self.source_mode = ReceiverSourceMode::Recording;
                self.recording_active = false;
                self.error = None;
                println!(
                    "[RECORDING] Loaded {} Hz / {} samples/s",
                    metadata.center_frequency_hz, metadata.sample_rate_hz
                );
            }
            Err(error) => self.error = Some(format!("Could not open recording: {error}")),
        }
    }

    fn send_recording_command(&mut self, command: ReceiverCommand) {
        if let Some(sender) = &self.tune_sender {
            if let Err(error) = sender.send(command) {
                self.error = Some(format!("Could not send recording command: {error}"));
            }
        }
    }

    fn request_tune(&mut self, frequency_hz: u64) {
        let frequency_hz = frequency_hz.clamp(MIN_TUNABLE_FREQUENCY_HZ, MAX_TUNABLE_FREQUENCY_HZ);

        if self.state != ReceiverState::Running {
            self.error = Some("Start the receiver before tuning.".to_string());
            return;
        }
        if self.recording_active || self.source_mode == ReceiverSourceMode::Recording {
            self.error =
                Some("Tuning is disabled while recording or playing a recording.".to_string());
            return;
        }

        let Some(sender) = &self.tune_sender else {
            self.error = Some("Receiver tuning channel is unavailable.".to_string());
            return;
        };

        if let Err(error) = sender.send(ReceiverCommand::Tune(frequency_hz)) {
            self.error = Some(format!("Could not send tuning request: {error}"));
        } else {
            self.scanner_active = false;
        }
    }

    fn add_marker_at_cursor(&mut self) {
        let Some(frequency_hz) = self.cursor_frequency_hz else {
            self.error = Some("Move the pointer over the spectrum first.".to_string());
            return;
        };

        self.marker_counter += 1;
        self.frequency_markers.push(FrequencyMarker {
            frequency_hz,
            label: format!("M{}", self.marker_counter),
        });
    }

    fn start_audio(&mut self) {
        if self.state != ReceiverState::Running {
            self.error = Some("Start the IQ source before playing audio.".to_string());
            return;
        }

        if self.config.sample_rate.0 != 2_400_000 {
            self.error = Some(
                "WFM/NFM/AM/SSB audio currently requires a 2.400 MS/s receiver sample rate."
                    .to_string(),
            );
            return;
        }

        if self.audio_stream.is_some() {
            return;
        }

        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            self.error = Some("No default audio output device is available.".to_string());
            return;
        };

        let supported_config = match device.default_output_config() {
            Ok(config) => config,
            Err(error) => {
                self.error = Some(format!("Could not query audio output: {error}"));
                return;
            }
        };

        let sample_rate = supported_config.sample_rate().0;
        let channels = supported_config.channels() as usize;
        let config: cpal::StreamConfig = supported_config.clone().into();
        let queue = Arc::clone(&self.audio_queue);
        let sample_format = supported_config.sample_format();

        let stream_result = match sample_format {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &config,
                {
                    let mut phase = 0.0_f64;
                    move |data: &mut [f32], _| {
                        fill_audio_output(data, channels, sample_rate, &queue, &mut phase);
                    }
                },
                |error| eprintln!("[AUDIO] Output stream error: {error}"),
                None,
            ),
            cpal::SampleFormat::I16 => {
                let queue = Arc::clone(&self.audio_queue);
                device.build_output_stream(
                    &config,
                    {
                        let mut phase = 0.0_f64;
                        move |data: &mut [i16], _| {
                            let mut temporary = vec![0.0_f32; data.len()];
                            fill_audio_output(
                                &mut temporary,
                                channels,
                                sample_rate,
                                &queue,
                                &mut phase,
                            );
                            for (output, sample) in data.iter_mut().zip(temporary) {
                                *output = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                            }
                        }
                    },
                    |error| eprintln!("[AUDIO] Output stream error: {error}"),
                    None,
                )
            }
            cpal::SampleFormat::U16 => {
                let queue = Arc::clone(&self.audio_queue);
                device.build_output_stream(
                    &config,
                    {
                        let mut phase = 0.0_f64;
                        move |data: &mut [u16], _| {
                            let mut temporary = vec![0.0_f32; data.len()];
                            fill_audio_output(
                                &mut temporary,
                                channels,
                                sample_rate,
                                &queue,
                                &mut phase,
                            );
                            for (output, sample) in data.iter_mut().zip(temporary) {
                                *output = ((sample.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32)
                                    as u16;
                            }
                        }
                    },
                    |error| eprintln!("[AUDIO] Output stream error: {error}"),
                    None,
                )
            }
            other => {
                self.error = Some(format!("Unsupported audio sample format: {other:?}"));
                return;
            }
        };

        match stream_result {
            Ok(stream) => {
                if let Err(error) = stream.play() {
                    self.error = Some(format!("Could not start audio output: {error}"));
                    return;
                }

                if let Ok(mut queue) = self.audio_queue.lock() {
                    queue.clear();
                }

                self.audio_output_sample_rate = sample_rate;
                self.audio_enabled.store(true, Ordering::Relaxed);
                self.audio_stream = Some(stream);
                self.error = None;
                println!(
                    "[AUDIO] WFM audio output started: {} Hz, {} channel(s)",
                    sample_rate, channels
                );
            }
            Err(error) => {
                self.error = Some(format!("Could not create audio output stream: {error}"));
            }
        }
    }

    fn stop_audio(&mut self) {
        self.audio_enabled.store(false, Ordering::Relaxed);
        self.audio_stream = None;

        if let Ok(mut queue) = self.audio_queue.lock() {
            queue.clear();
        }

        println!("[AUDIO] Audio output stopped");
    }

    fn stop_receiver(&mut self) {
        self.stop_audio();

        if let Some(stop_flag) = &self.stop_flag {
            stop_flag.store(true, Ordering::Relaxed);
        }
    }

    // ---------------------------------------------------------
    // WATERFALL DATA
    // ---------------------------------------------------------

    fn update_waterfall(&mut self, spectrum: &Spectrum, ctx: &egui::Context) {
        let count = spectrum.len();

        if count == 0 {
            return;
        }

        // Compress each FFT into one fixed-width row. Maximum aggregation
        // preserves narrow peaks when reducing 65,536 bins to 512 columns.
        let mut row = vec![-160.0_f32; WATERFALL_WIDTH];

        for (x, level) in row.iter_mut().enumerate() {
            let start = x * count / WATERFALL_WIDTH;
            let end = ((x + 1) * count / WATERFALL_WIDTH)
                .max(start + 1)
                .min(count);

            *level = spectrum.magnitudes_dbfs[start..end]
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max);
        }

        // Scroll old rows upward and write the newest row at the bottom.
        self.waterfall_levels.copy_within(WATERFALL_WIDTH.., 0);

        let bottom_start = (self.waterfall_height - 1) * WATERFALL_WIDTH;

        self.waterfall_levels[bottom_start..].copy_from_slice(&row);

        self.upload_waterfall_texture(ctx);
    }

    fn clear_waterfall(&mut self, ctx: &egui::Context) {
        self.waterfall_levels.fill(-160.0);
        self.upload_waterfall_texture(ctx);
    }

    /// Resize the history while retaining the newest rows.
    fn resize_waterfall_history(&mut self, new_height: usize) {
        let new_height = new_height.max(1);

        if new_height == self.waterfall_height {
            return;
        }

        let old_height = self.waterfall_height;
        let rows_to_keep = old_height.min(new_height);

        let old_start_row = old_height - rows_to_keep;
        let new_start_row = new_height - rows_to_keep;

        let mut resized_levels = vec![-160.0; WATERFALL_WIDTH * new_height];

        for row in 0..rows_to_keep {
            let old_start = (old_start_row + row) * WATERFALL_WIDTH;
            let new_start = (new_start_row + row) * WATERFALL_WIDTH;

            resized_levels[new_start..new_start + WATERFALL_WIDTH]
                .copy_from_slice(&self.waterfall_levels[old_start..old_start + WATERFALL_WIDTH]);
        }

        self.waterfall_height = new_height;
        self.waterfall_levels = resized_levels;
        self.waterfall_pixels = vec![egui::Color32::BLACK; WATERFALL_WIDTH * new_height];

        // The texture dimensions changed, so recreate it on the next upload.
        self.waterfall_texture = None;
    }

    /// Recolor the complete history using the selected palette and dBFS range.
    fn upload_waterfall_texture(&mut self, ctx: &egui::Context) {
        for (pixel, level) in self
            .waterfall_pixels
            .iter_mut()
            .zip(self.waterfall_levels.iter())
        {
            *pixel = waterfall_color(*level, self.min_dbfs, self.max_dbfs, self.waterfall_palette);
        }

        let image = egui::ColorImage::new(
            [WATERFALL_WIDTH, self.waterfall_height],
            self.waterfall_pixels.clone(),
        );

        if let Some(texture) = &mut self.waterfall_texture {
            texture.set(image, egui::TextureOptions::NEAREST);
        } else {
            self.waterfall_texture =
                Some(ctx.load_texture("rustsdr-waterfall", image, egui::TextureOptions::NEAREST));
        }

        self.waterfall_render_min_dbfs = self.min_dbfs;
        self.waterfall_render_max_dbfs = self.max_dbfs;
    }

    // ---------------------------------------------------------
    // RECEIVE SPECTRUM UPDATES
    // ---------------------------------------------------------

    fn poll_stream(&mut self, ctx: &egui::Context) {
        let messages: Vec<StreamMessage> = self
            .stream_receiver
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();

        for message in messages {
            match message {
                StreamMessage::Spectrum(spectrum, iq_analysis) => {
                    self.iq_analysis = Some(iq_analysis);
                    self.detected_peaks = detect_peaks(
                        &spectrum,
                        PeakDetectionConfig {
                            threshold_dbfs: self.peak_threshold_dbfs,
                            min_prominence_db: 6.0,
                            min_spacing_hz: 12_500.0,
                            max_peaks: 24,
                        },
                    );
                    self.update_waterfall(&spectrum, ctx);

                    if self.peak_hold.len() != spectrum.len() {
                        self.peak_hold = vec![f32::NEG_INFINITY; spectrum.len()];
                    }

                    for (held, current) in self
                        .peak_hold
                        .iter_mut()
                        .zip(spectrum.magnitudes_dbfs.iter())
                    {
                        *held = held.max(*current);
                    }

                    self.spectrum = Some(spectrum);
                }
                StreamMessage::ScanSignal(peak) => {
                    if let Some(existing) = self
                        .scan_results
                        .iter_mut()
                        .find(|p| (p.frequency_hz - peak.frequency_hz).abs() < 12_500.0)
                    {
                        if peak.level_dbfs > existing.level_dbfs {
                            *existing = peak;
                        }
                    } else {
                        self.scan_results.push(peak);
                        self.scan_results
                            .sort_by(|a, b| b.level_dbfs.total_cmp(&a.level_dbfs));
                        self.scan_results.truncate(200);
                    }
                }
                StreamMessage::ScanStopped => {
                    self.scanner_active = false;
                }
                StreamMessage::Tuned(frequency_hz) => {
                    self.config.center_frequency.0 = frequency_hz;
                    self.spectrum = None;
                    self.iq_analysis = None;
                    self.detected_peaks.clear();
                    self.peak_hold.clear();
                    self.clear_waterfall(ctx);
                    self.error = None;
                    println!(
                        "[TUNER] Center frequency: {:.6} MHz",
                        frequency_hz as f64 / 1_000_000.0
                    );
                }
                StreamMessage::Error(error) => {
                    self.error = Some(error);
                }
                StreamMessage::Recording(active) => {
                    self.recording_active = active;
                    if active {
                        self.scanner_active = false;
                    }
                }
                StreamMessage::Stopped => {
                    self.scanner_active = false;
                    self.stop_audio();
                    self.state = if self.error.is_some() {
                        ReceiverState::Error
                    } else {
                        ReceiverState::Idle
                    };

                    self.recording_active = false;
                    self.stop_flag = None;
                    self.stream_receiver = None;
                    self.tune_sender = None;
                }
            }
        }

        if self.state == ReceiverState::Running {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    // ---------------------------------------------------------
    // RESIZABLE DISPLAY SPLITTERS
    // ---------------------------------------------------------

    fn plot_height_splitter(&mut self, ui: &mut egui::Ui, spectrum: bool) {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 9.0), egui::Sense::drag());
        let active = response.hovered() || response.dragged();
        ui.painter().rect_filled(
            egui::Rect::from_center_size(rect.center(), egui::vec2(72.0, 3.0)),
            2.0,
            if active {
                egui::Color32::from_rgb(80, 150, 220)
            } else {
                egui::Color32::from_gray(70)
            },
        );
        if response.dragged() {
            let delta = response.drag_delta().y;
            if spectrum {
                self.spectrum_plot_height = (self.spectrum_plot_height + delta).clamp(140.0, 700.0);
            } else {
                self.waterfall_plot_height =
                    (self.waterfall_plot_height + delta).clamp(100.0, 700.0);
            }
        }
        response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
    }

    // ---------------------------------------------------------
    // HEADER
    // ---------------------------------------------------------

    fn header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("RustSDR");
            ui.separator();
            ui.label("Software Defined Radio");

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (color, text) = match self.state {
                    ReceiverState::Running if self.source_mode == ReceiverSourceMode::Recording => {
                        (egui::Color32::LIGHT_GREEN, "● PLAYING RECORDING")
                    }
                    ReceiverState::Running if self.recording_active => {
                        (egui::Color32::LIGHT_RED, "● RECORDING IQ")
                    }
                    ReceiverState::Running => (egui::Color32::LIGHT_GREEN, "● RECEIVING"),
                    ReceiverState::Error => (egui::Color32::LIGHT_RED, "● ERROR"),
                    _ if !self.devices.is_empty() => {
                        (egui::Color32::LIGHT_GREEN, "● DEVICE DETECTED")
                    }
                    _ => (egui::Color32::LIGHT_RED, "● NO DEVICE"),
                };

                ui.colored_label(color, text);
            });
        });

        ui.separator();
    }

    // ---------------------------------------------------------
    // DEVICE PANEL
    // ---------------------------------------------------------

    fn device_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading("SDR Hardware");

        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.scanning && self.state != ReceiverState::Running,
                    egui::Button::new("↻ Scan Devices"),
                )
                .clicked()
            {
                self.scan_devices(ctx.clone());
            }

            if self.scanning {
                ui.spinner();
                ui.label("Scanning USB devices...");
            }
        });

        ui.separator();

        if self.devices.is_empty() {
            ui.label("No RTL-SDR receiver detected.");
        }

        for device in &self.devices {
            let selected = self.selected_device.as_ref() == Some(&device.id);

            let title = format!(
                "{} ({:04X}:{:04X})",
                device.name, device.vendor_id, device.product_id
            );

            if self.state == ReceiverState::Running {
                let _ = ui.selectable_label(selected, title);
            } else if ui.selectable_label(selected, title).clicked() {
                self.selected_device = Some(device.id.clone());
            }

            ui.indent(&device.id, |ui| {
                ui.label(format!(
                    "Manufacturer: {}",
                    device.manufacturer.as_deref().unwrap_or("Unknown")
                ));

                ui.label(format!(
                    "Serial: {}",
                    device.serial.as_deref().unwrap_or("Unavailable")
                ));

                ui.label(format!("Driver: {}", device.driver));
                ui.label(format!("Device index: {}", device.index));
            });
        }

        if let Some(error) = &self.error {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        }
    }

    // ---------------------------------------------------------
    // RECEIVER CONTROLS
    // ---------------------------------------------------------

    fn receiver_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading("Receiver Configuration");

        ui.group(|ui| {
            ui.label("IQ source");
            ui.add_enabled_ui(self.state != ReceiverState::Running, |ui| {
                egui::ComboBox::from_id_salt("iq_source_mode")
                    .selected_text(match self.source_mode {
                        ReceiverSourceMode::Hardware => "RTL-SDR hardware",
                        ReceiverSourceMode::Recording => "Recorded IQ (.rsdr)",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.source_mode, ReceiverSourceMode::Hardware, "RTL-SDR hardware");
                        ui.selectable_value(&mut self.source_mode, ReceiverSourceMode::Recording, "Recorded IQ (.rsdr)");
                    });
            });

            if self.source_mode == ReceiverSourceMode::Recording {
                ui.horizontal(|ui| {
                    ui.label("Recording file:");
                    ui.text_edit_singleline(&mut self.playback_path);
                    if ui.add_enabled(self.state != ReceiverState::Running, egui::Button::new("Load")).clicked() {
                        self.load_recording();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Playback speed:");
                    if ui.add(egui::Slider::new(&mut self.playback_speed, 0.25..=4.0).suffix("x")).changed()
                        && self.state == ReceiverState::Running
                    {
                        self.send_recording_command(ReceiverCommand::SetPlaybackSpeed(self.playback_speed));
                    }
                });
                ui.small("Load a recording to populate its centre frequency and sample rate, then start playback.");
            }

            if self.source_mode == ReceiverSourceMode::Hardware {
                ui.horizontal(|ui| {
                    ui.label("Save IQ to:");
                    ui.text_edit_singleline(&mut self.recording_path);
                    if self.state == ReceiverState::Running {
                        if self.recording_active {
                            if ui.button("■ Stop Recording").clicked() {
                                self.send_recording_command(ReceiverCommand::StopRecording);
                            }
                        } else if ui.button("● Record IQ").clicked() {
                            self.send_recording_command(ReceiverCommand::StartRecording(self.recording_path.clone()));
                        }
                    }
                });
                if self.recording_active {
                    ui.colored_label(egui::Color32::LIGHT_RED, "● Recording raw IQ — tuning and AFC are paused");
                }
            }
        });

        // Independent, optional IQ-domain channel filter. The raw spectrum remains
        // unfiltered so the user can compare the selected passband against the RF view.
        ui.group(|ui| {
            let mut enabled = self.channel_filter_enabled.load(Ordering::Relaxed);
            if ui.checkbox(&mut enabled, "Enable experimental channel filter").changed() {
                self.channel_filter_enabled.store(enabled, Ordering::Relaxed);
            }

            let mut low = self.channel_filter_low_hz.load(Ordering::Relaxed);
            let mut high = self.channel_filter_high_hz.load(Ordering::Relaxed);
            let bandwidth = (high - low).max(0) as f32 / 1_000.0;
            let selected_preset = [12.5_f32, 25.0, 50.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1_000.0, 1_500.0]
                .iter()
                .find(|preset| (bandwidth - **preset).abs() < 0.6);
            let preset_label = selected_preset
                .map(|value| format!("{value} kHz"))
                .unwrap_or_else(|| "Custom".to_string());

            ui.horizontal_wrapped(|ui| {
                ui.label("Channel bandwidth:");
                egui::ComboBox::from_id_salt("rf_channel_bandwidth")
                    .selected_text(preset_label)
                    .show_ui(ui, |ui| {
                        for (khz, label) in [
                            (12_500, "12.5 kHz"),
                            (25_000, "25 kHz"),
                            (50_000, "50 kHz"),
                            (100_000, "100 kHz"),
                            (150_000, "150 kHz"),
                            (200_000, "200 kHz"),
                            (300_000, "300 kHz"),
                            (500_000, "500 kHz"),
                            (1_000_000, "1 MHz"),
                            (1_500_000, "1.5 MHz"),
                        ] {
                            if ui.selectable_label((high - low) == khz, label).clicked() {
                                low = -(khz / 2);
                                high = khz / 2;
                                self.channel_filter_low_hz.store(low, Ordering::Relaxed);
                                self.channel_filter_high_hz.store(high, Ordering::Relaxed);
                            }
                        }
                    });
                ui.label(format!("{:.1} kHz", bandwidth));
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Low edge: {:+.1} kHz", low as f32 / 1_000.0));
                ui.label(format!("High edge: {:+.1} kHz", high as f32 / 1_000.0));
                if ui.button("Reset edges").clicked() {
                    low = -100_000;
                    high = 100_000;
                    self.channel_filter_low_hz.store(low, Ordering::Relaxed);
                    self.channel_filter_high_hz.store(high, Ordering::Relaxed);
                }
            });
            ui.small("Drag either filter edge on the spectrum. The filter affects demodulated audio only; spectrum and waterfall remain raw for A/B comparison.");
        });

        // DragValue accepts direct keyboard entry and mouse-wheel increments.
        // Keep it live while receiving so the user can tune without stopping.
        let mut frequency_changed = false;
        ui.horizontal(|ui| {
            ui.label("Center frequency:");
            let mut mhz = self.config.center_frequency.0 as f64 / 1_000_000.0;
            frequency_changed = ui
                .add_enabled(
                    self.source_mode == ReceiverSourceMode::Hardware && !self.recording_active,
                    egui::DragValue::new(&mut mhz)
                        .speed(0.001)
                        .range(25.0..=1_760.0)
                        .fixed_decimals(6)
                        .suffix(" MHz"),
                )
                .changed();
            if frequency_changed {
                self.config.center_frequency.0 = (mhz * 1_000_000.0).round().clamp(
                    MIN_TUNABLE_FREQUENCY_HZ as f64,
                    MAX_TUNABLE_FREQUENCY_HZ as f64,
                ) as u64;
            }
            ui.label("Type a frequency or scroll over the value");
        });
        if frequency_changed && self.state == ReceiverState::Running {
            self.request_tune(self.config.center_frequency.0);
        }

        ui.add_enabled_ui(self.state != ReceiverState::Running, |ui| {
            ui.horizontal(|ui| {
                ui.label("Demodulation:");
                egui::ComboBox::from_id_salt("demodulation_mode")
                    .selected_text(self.demodulation_mode.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.demodulation_mode,
                            DemodulationMode::Wfm,
                            "WFM — Broadcast FM",
                        );
                        ui.selectable_value(
                            &mut self.demodulation_mode,
                            DemodulationMode::Nfm,
                            "NFM — Narrowband FM",
                        );
                        ui.selectable_value(
                            &mut self.demodulation_mode,
                            DemodulationMode::Am,
                            "AM — Amplitude Modulation",
                        );
                        ui.selectable_value(
                            &mut self.demodulation_mode,
                            DemodulationMode::SsbUsb,
                            "SSB — USB (Upper Sideband)",
                        );
                        ui.selectable_value(
                            &mut self.demodulation_mode,
                            DemodulationMode::SsbLsb,
                            "SSB — LSB (Lower Sideband)",
                        );
                        ui.selectable_value(
                            &mut self.demodulation_mode,
                            DemodulationMode::Cw,
                            "CW — Morse code",
                        );
                    });
            });

            if self.demodulation_mode == DemodulationMode::Nfm {
                ui.horizontal(|ui| {
                    ui.label("NFM channel:");
                    egui::ComboBox::from_id_salt("nfm_bandwidth")
                        .selected_text(match self.nfm_bandwidth {
                            NfmBandwidth::Khz12_5 => "12.5 kHz",
                            NfmBandwidth::Khz25 => "25 kHz",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.nfm_bandwidth,
                                NfmBandwidth::Khz12_5,
                                "12.5 kHz",
                            );
                            ui.selectable_value(
                                &mut self.nfm_bandwidth,
                                NfmBandwidth::Khz25,
                                "25 kHz",
                            );
                        });
                });
            }

            if self.demodulation_mode == DemodulationMode::Am {
                ui.horizontal_wrapped(|ui| {
                    ui.label("AM channel bandwidth:");
                    egui::ComboBox::from_id_salt("am_bandwidth")
                        .selected_text(self.am_bandwidth.label())
                        .show_ui(ui, |ui| {
                            for bandwidth in [
                                AmBandwidth::Khz5,
                                AmBandwidth::Khz6,
                                AmBandwidth::Khz8,
                                AmBandwidth::Khz10,
                                AmBandwidth::Khz12,
                            ] {
                                ui.selectable_value(
                                    &mut self.am_bandwidth,
                                    bandwidth,
                                    bandwidth.label(),
                                );
                            }
                        });
                });
            }

            ui.horizontal(|ui| {
                ui.label("Sample rate:");

                egui::ComboBox::from_id_salt("sample_rate")
                    .selected_text(format!(
                        "{:.3} MS/s",
                        self.config.sample_rate.0 as f32 / 1_000_000.0
                    ))
                    .show_ui(ui, |ui| {
                        for rate in [1_024_000, 1_800_000, 2_048_000, 2_400_000, 2_560_000] {
                            ui.selectable_value(
                                &mut self.config.sample_rate.0,
                                rate,
                                format!("{:.3} MS/s", rate as f32 / 1_000_000.0),
                            );
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label("RF gain:");

                let mut automatic = self.config.gain_db.is_none();

                if ui.checkbox(&mut automatic, "Automatic").changed() {
                    self.config.gain_db = if automatic { None } else { Some(20.0) };
                }

                if let Some(gain) = &mut self.config.gain_db {
                    ui.add(egui::Slider::new(gain, 0.0..=49.6).suffix(" dB"));
                }
            });
        });

        // SSB filter bandwidth is configured before starting the receiver.
        if matches!(
            self.demodulation_mode,
            DemodulationMode::SsbUsb | DemodulationMode::SsbLsb
        ) {
            ui.horizontal(|ui| {
                ui.label("SSB bandwidth:");
                ui.add_enabled_ui(self.state != ReceiverState::Running, |ui| {
                    egui::ComboBox::from_id_salt("ssb_bandwidth")
                        .selected_text(self.ssb_bandwidth.label())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.ssb_bandwidth,
                                SsbBandwidth::Khz1_8,
                                "1.8 kHz — narrow",
                            );
                            ui.selectable_value(
                                &mut self.ssb_bandwidth,
                                SsbBandwidth::Khz2_4,
                                "2.4 kHz — balanced",
                            );
                            ui.selectable_value(
                                &mut self.ssb_bandwidth,
                                SsbBandwidth::Khz3_0,
                                "3.0 kHz — wide",
                            );
                        });
                });
            });
            if self.state == ReceiverState::Running {
                ui.small("Stop the receiver to change the SSB filter bandwidth.");
            }
        }

        // Audio squelch is a demodulated-audio noise gate, not an RF RSSI squelch.
        ui.horizontal_wrapped(|ui| {
            let mut enabled = self.audio_squelch_enabled.load(Ordering::Relaxed);
            if ui.checkbox(&mut enabled, "Audio squelch").changed() {
                self.audio_squelch_enabled.store(enabled, Ordering::Relaxed);
            }
            let mut threshold = self.audio_squelch_threshold_dbfs.load(Ordering::Relaxed);
            ui.add_enabled(
                enabled,
                egui::Slider::new(&mut threshold, -80..=-20)
                    .suffix(" dBFS")
                    .text("Gate threshold"),
            );
            self.audio_squelch_threshold_dbfs
                .store(threshold, Ordering::Relaxed);
        });
        ui.small("Closes the audio during quiet/noisy passages. This measures demodulated audio level, not RF signal strength.");

        // Relative channel power meter and RF-level squelch.
        let channel_level = self.channel_level_dbfs_x10.load(Ordering::Relaxed) as f32 / 10.0;
        let meter_fraction = ((channel_level + 120.0) / 120.0).clamp(0.0, 1.0);
        ui.horizontal(|ui| {
            ui.label("Channel level:");
            ui.add(
                egui::ProgressBar::new(meter_fraction)
                    .desired_width(150.0)
                    .text(format!("{channel_level:.1} dBFS")),
            );
        });
        ui.small("Relative FFT channel power; not calibrated RSSI or S-units.");
        ui.horizontal_wrapped(|ui| {
            let mut enabled = self.rf_squelch_enabled.load(Ordering::Relaxed);
            if ui.checkbox(&mut enabled, "RF squelch").changed() {
                self.rf_squelch_enabled.store(enabled, Ordering::Relaxed);
            }
            let mut threshold = self.rf_squelch_threshold_dbfs.load(Ordering::Relaxed);
            ui.add_enabled(
                enabled,
                egui::Slider::new(&mut threshold, -120..=-20)
                    .suffix(" dBFS")
                    .text("RF threshold"),
            );
            self.rf_squelch_threshold_dbfs
                .store(threshold, Ordering::Relaxed);
        });
        ui.small("Uses power in the tuned channel's FFT bandwidth. Set the threshold above the noise floor and below the wanted signal.");

        // FM automatic frequency control. This estimates the mean instantaneous
        // frequency offset from IQ phase increments and gently corrects the tuner.
        let fm_mode = matches!(
            self.demodulation_mode,
            DemodulationMode::Wfm | DemodulationMode::Nfm
        );
        let mut afc = self.afc_enabled.load(Ordering::Relaxed);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(fm_mode, egui::Checkbox::new(&mut afc, "FM AFC"))
                .changed()
            {
                self.afc_enabled.store(afc, Ordering::Relaxed);
                self.afc_offset_hz.store(0, Ordering::Relaxed);
            }
            let offset = self.afc_offset_hz.load(Ordering::Relaxed);
            ui.label(format!("Estimated residual offset: {offset:+} Hz"));
        });
        ui.small("AFC is available for WFM/NFM. It slowly corrects tuner offset (up to ±25 kHz); disable it if tuning drifts on weak or unusual signals.");

        // AM detector selection and audio AGC are live controls.
        if self.demodulation_mode == DemodulationMode::Am {
            let mut synchronous = self.am_sync_detection_enabled.load(Ordering::Relaxed);
            if ui
                .checkbox(&mut synchronous, "Synchronous AM detection")
                .changed()
            {
                self.am_sync_detection_enabled
                    .store(synchronous, Ordering::Relaxed);
            }
            ui.small("Coherent carrier tracking can reduce fading distortion when the AM carrier is stable and tuned near the channel centre.");

            let mut agc_enabled = self.am_agc_enabled.load(Ordering::Relaxed);
            if ui
                .checkbox(&mut agc_enabled, "AM audio AGC (automatic volume)")
                .changed()
            {
                self.am_agc_enabled.store(agc_enabled, Ordering::Relaxed);
            }
            ui.small("AM AGC stabilizes audio volume using smoothed RMS level control.");
        }

        // SSB AGC can be toggled live while the receiver is running.
        if matches!(
            self.demodulation_mode,
            DemodulationMode::SsbUsb | DemodulationMode::SsbLsb | DemodulationMode::Cw
        ) {
            let mut agc_enabled = self.ssb_agc_enabled.load(Ordering::Relaxed);
            if ui
                .checkbox(
                    &mut agc_enabled,
                    if self.demodulation_mode == DemodulationMode::Cw {
                        "CW audio AGC (automatic volume)"
                    } else {
                        "SSB audio AGC (automatic volume)"
                    },
                )
                .changed()
            {
                self.ssb_agc_enabled.store(agc_enabled, Ordering::Relaxed);
            }
            ui.small("AGC uses fast attack and slower release to reduce volume changes.");
        }

        // BFO remains adjustable while the receiver is running.
        if matches!(
            self.demodulation_mode,
            DemodulationMode::SsbUsb | DemodulationMode::SsbLsb | DemodulationMode::Cw
        ) {
            ui.horizontal_wrapped(|ui| {
                ui.label(if self.demodulation_mode == DemodulationMode::Cw {
                    "CW beat pitch:"
                } else {
                    "SSB BFO:"
                });
                let mut bfo_hz = self.bfo_frequency_hz.load(Ordering::Relaxed);
                let mut changed = ui
                    .add(
                        egui::Slider::new(&mut bfo_hz, -3_000..=3_000)
                            .step_by(10.0)
                            .suffix(" Hz"),
                    )
                    .changed();

                changed |= ui
                    .add(
                        egui::DragValue::new(&mut bfo_hz)
                            .speed(10)
                            .range(-3_000..=3_000)
                            .suffix(" Hz"),
                    )
                    .changed();

                for (label, delta) in [("−100", -100), ("−10", -10), ("+10", 10), ("+100", 100)]
                {
                    if ui.small_button(label).clicked() {
                        bfo_hz = (bfo_hz + delta).clamp(-3_000, 3_000);
                        changed = true;
                    }
                }

                if ui.small_button("Reset BFO").clicked() {
                    bfo_hz = 0;
                    changed = true;
                }

                if changed {
                    self.bfo_frequency_hz.store(bfo_hz, Ordering::Relaxed);
                }

                ui.label(format!("Current: {bfo_hz:+} Hz"));
            });
            ui.label(if self.demodulation_mode == DemodulationMode::Cw {
                "Adjust the CW sidetone pitch. Tune the RF centre near the Morse carrier."
            } else {
                "Adjusts received audio pitch without retuning the RF centre frequency."
            });
        }

        ui.separator();

        ui.horizontal(|ui| {
            if self.state == ReceiverState::Running {
                if ui.button("■ Stop Receiver").clicked() {
                    self.stop_receiver();
                }
            } else if ui
                .add_enabled(
                    self.source_mode == ReceiverSourceMode::Recording
                        || self.selected_device.is_some(),
                    egui::Button::new(if self.source_mode == ReceiverSourceMode::Recording {
                        "▶ Play Recording"
                    } else {
                        "▶ Start Receiver"
                    }),
                )
                .clicked()
            {
                self.start_receiver(ctx.clone());
            }

            match self.state {
                ReceiverState::Running => {
                    ui.spinner();
                    ui.label("Receiving IQ samples...");
                }
                ReceiverState::Idle => {
                    ui.label("Receiver stopped");
                }
                ReceiverState::Disconnected => {
                    ui.label("Disconnected");
                }
                ReceiverState::Error => {
                    ui.colored_label(egui::Color32::LIGHT_RED, "Receiver error");
                }
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Audio:");

            if self.audio_stream.is_some() {
                if ui.button("■ Stop Audio").clicked() {
                    self.stop_audio();
                }
                ui.colored_label(
                    egui::Color32::LIGHT_GREEN,
                    format!("Playing mono {}", self.demodulation_mode.label()),
                );
            } else {
                if ui
                    .add_enabled(
                        self.state == ReceiverState::Running,
                        egui::Button::new("▶ Play Audio"),
                    )
                    .clicked()
                {
                    self.start_audio();
                }
                ui.label(format!("48 kHz mono {}", self.demodulation_mode.label()));
            }

            ui.label(format!("Output: {} Hz", self.audio_output_sample_rate));
        });
    }

    // ---------------------------------------------------------
    // SPECTRUM DISPLAY
    // ---------------------------------------------------------

    fn spectrum_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("FFT size:");
            egui::ComboBox::from_id_salt("runtime_fft_size")
                .selected_text(format!("{}", self.fft_size))
                .show_ui(ui, |ui| {
                    for size in SUPPORTED_FFT_SIZES {
                        if ui
                            .selectable_value(&mut self.fft_size, size, format!("{}", size))
                            .changed()
                        {
                            self.fft_size_shared.store(size, Ordering::Relaxed);
                            self.peak_hold.clear();
                            self.iq_analysis = None;
                        }
                    }
                });
            ui.label("FFT averaging:");
            if ui
                .add(egui::Slider::new(&mut self.fft_averages, 1..=32).text("frames"))
                .changed()
            {
                self.fft_averages_shared
                    .store(self.fft_averages, Ordering::Relaxed);
            }
            ui.label("Peak threshold:");
            ui.add(egui::Slider::new(&mut self.peak_threshold_dbfs, -120.0..=0.0).suffix(" dBFS"));
        });
        // Amplitude display controls.
        ui.horizontal_wrapped(|ui| {
            ui.label("dBFS range:");

            ui.add(egui::Slider::new(&mut self.min_dbfs, -160.0..=-21.0).text("Min"));

            ui.add(egui::Slider::new(&mut self.max_dbfs, -20.0..=0.0).text("Max"));

            if ui.button("Clear Peak Hold").clicked() {
                self.peak_hold.clear();
            }
        });

        // Frequency zoom and pan controls.
        ui.horizontal_wrapped(|ui| {
            ui.label("Frequency zoom:");

            ui.add(
                egui::Slider::new(&mut self.zoom_factor, 1.0..=16.0)
                    .logarithmic(true)
                    .suffix("×"),
            );

            ui.add_enabled(
                self.zoom_factor > 1.001,
                egui::Slider::new(&mut self.pan_position, -1.0..=1.0).text("Pan"),
            );

            if ui.button("Reset View").clicked() {
                self.zoom_factor = 1.0;
                self.pan_position = 0.0;
            }
        });

        ui.horizontal_wrapped(|ui| {
            let cursor_text = self
                .cursor_frequency_hz
                .map(|frequency| format!("Cursor: {:.6} MHz", frequency as f64 / 1_000_000.0))
                .unwrap_or_else(|| "Cursor: —".to_string());
            ui.label(cursor_text);

            if ui.button("Add Marker at Cursor").clicked() {
                self.add_marker_at_cursor();
            }

            if ui.button("Remove Last Marker").clicked() {
                self.frequency_markers.pop();
            }

            if ui.button("Clear Markers").clicked() {
                self.frequency_markers.clear();
            }
        });

        ui.horizontal(|ui| {
            ui.heading("Spectrum Analyzer");

            if let Some(spectrum) = &self.spectrum {
                ui.separator();
                ui.label(format!("FFT: {}", spectrum.len()));
                ui.label(format!("Resolution: {:.2} Hz", spectrum.bin_width_hz));
                ui.label(format!("Zoom: {:.2}×", self.zoom_factor));
            }
        });

        let min_dbfs = self.min_dbfs;
        let max_dbfs = self.max_dbfs;
        let zoom_factor = self.zoom_factor;
        let pan_position = self.pan_position;

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), self.spectrum_plot_height),
            egui::Sense::click_and_drag(),
        );

        let rect = response.rect;
        painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(12, 19, 29));

        let plot = egui::Rect::from_min_max(
            rect.min + egui::vec2(48.0, 12.0),
            rect.max - egui::vec2(12.0, 28.0),
        );

        let mut hovered_frequency_hz = None;
        let mut clicked_frequency_hz = None;

        let grid = egui::Color32::from_rgb(43, 57, 72);
        let text_color = egui::Color32::LIGHT_GRAY;

        // Horizontal dBFS grid.
        for i in 0..=5 {
            let fraction = i as f32 / 5.0;
            let y = plot.top() + plot.height() * fraction;

            painter.line_segment(
                [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
                egui::Stroke::new(1.0, grid),
            );

            let db = max_dbfs - fraction * (max_dbfs - min_dbfs);

            painter.text(
                egui::pos2(rect.left() + 4.0, y),
                egui::Align2::LEFT_CENTER,
                format!("{db:.0}"),
                egui::FontId::monospace(10.0),
                text_color,
            );
        }

        // Vertical frequency grid.
        for i in 0..=10 {
            let fraction = i as f32 / 10.0;
            let x = plot.left() + plot.width() * fraction;

            painter.line_segment(
                [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
                egui::Stroke::new(1.0, grid),
            );
        }

        if let Some(spectrum) = &self.spectrum {
            let count = spectrum.len();

            if count >= 2 {
                // Calculate the visible FFT-bin range.
                // pan_position -1 = left edge, 0 = center, +1 = right edge.
                let visible_bins = ((count as f32 / zoom_factor).round() as usize).clamp(2, count);

                let maximum_start = count - visible_bins;
                let centered_start = maximum_start as f32 / 2.0;
                let pan_offset = pan_position.clamp(-1.0, 1.0) * centered_start;

                let start_index = (centered_start + pan_offset)
                    .round()
                    .clamp(0.0, maximum_start as f32) as usize;

                let end_index = start_index + visible_bins;
                let visible_count = visible_bins;

                let frequency_at_x = |position: egui::Pos2| -> Option<u64> {
                    if !plot.contains(position) {
                        return None;
                    }
                    let fraction = ((position.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
                    let index = (start_index as f32 + fraction * (visible_count - 1) as f32).round()
                        as usize;
                    spectrum
                        .frequency_at(index)
                        .filter(|frequency| frequency.is_finite() && *frequency >= 0.0)
                        .map(|frequency| frequency.round() as u64)
                };

                if let Some(pointer) = response.hover_pos() {
                    hovered_frequency_hz = frequency_at_x(pointer);
                }
                if response.clicked() {
                    if let Some(pointer) = response.interact_pointer_pos() {
                        clicked_frequency_hz = frequency_at_x(pointer);
                    }
                }

                let x_for_index = |index: usize| {
                    let relative =
                        index.saturating_sub(start_index) as f32 / (visible_count - 1) as f32;

                    plot.left() + relative * plot.width()
                };

                let first_visible_hz = spectrum.frequency_at(start_index).unwrap_or(0.0);
                let last_visible_hz = spectrum.frequency_at(end_index - 1).unwrap_or(0.0);
                let frequency_to_x = |frequency_hz: f64| -> Option<f32> {
                    if frequency_hz < first_visible_hz || frequency_hz > last_visible_hz {
                        return None;
                    }
                    let fraction = ((frequency_hz - first_visible_hz)
                        / (last_visible_hz - first_visible_hz).max(1.0))
                        as f32;
                    Some(plot.left() + fraction * plot.width())
                };

                let tuned_center_hz = self.config.center_frequency.0 as f64;
                let filter_low_hz =
                    tuned_center_hz + self.channel_filter_low_hz.load(Ordering::Relaxed) as f64;
                let filter_high_hz =
                    tuned_center_hz + self.channel_filter_high_hz.load(Ordering::Relaxed) as f64;
                let filter_enabled = self.channel_filter_enabled.load(Ordering::Relaxed);
                let low_x = frequency_to_x(filter_low_hz);
                let high_x = frequency_to_x(filter_high_hz);

                if let (Some(left), Some(right)) = (low_x, high_x) {
                    let selection = egui::Rect::from_min_max(
                        egui::pos2(left.min(right), plot.top()),
                        egui::pos2(left.max(right), plot.bottom()),
                    );
                    painter.rect_filled(
                        selection,
                        0.0,
                        if filter_enabled {
                            egui::Color32::from_rgba_unmultiplied(40, 145, 230, 35)
                        } else {
                            egui::Color32::from_rgba_unmultiplied(150, 150, 150, 18)
                        },
                    );
                    let edge_color = if filter_enabled {
                        egui::Color32::from_rgb(80, 180, 255)
                    } else {
                        egui::Color32::from_gray(130)
                    };
                    for x in [left, right] {
                        painter.line_segment(
                            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
                            egui::Stroke::new(2.0, edge_color),
                        );
                        painter.circle_filled(egui::pos2(x, plot.top() + 7.0), 4.0, edge_color);
                    }
                }

                // Grab the nearest filter edge and move it independently.
                if response.drag_started() {
                    if let Some(pointer) = response.interact_pointer_pos() {
                        let low_distance = low_x.map(|x| (pointer.x - x).abs()).unwrap_or(f32::MAX);
                        let high_distance =
                            high_x.map(|x| (pointer.x - x).abs()).unwrap_or(f32::MAX);
                        self.channel_filter_drag_edge = if low_distance.min(high_distance) <= 10.0 {
                            Some(if low_distance <= high_distance {
                                ChannelFilterEdge::Low
                            } else {
                                ChannelFilterEdge::High
                            })
                        } else {
                            None
                        };
                    }
                }
                if response.dragged() {
                    if let (Some(edge), Some(pointer)) = (
                        self.channel_filter_drag_edge,
                        response.interact_pointer_pos(),
                    ) {
                        if let Some(frequency) = frequency_at_x(pointer) {
                            let offset = frequency as i64 - self.config.center_frequency.0 as i64;
                            let sample_limit =
                                (self.config.sample_rate.0 as i64 / 2 - 2_500).max(5_000);
                            let mut low = self.channel_filter_low_hz.load(Ordering::Relaxed) as i64;
                            let mut high =
                                self.channel_filter_high_hz.load(Ordering::Relaxed) as i64;
                            match edge {
                                ChannelFilterEdge::Low => {
                                    low = offset.clamp(-sample_limit, high - 5_000);
                                }
                                ChannelFilterEdge::High => {
                                    high = offset.clamp(low + 5_000, sample_limit);
                                }
                            }
                            self.channel_filter_low_hz
                                .store(low as i32, Ordering::Relaxed);
                            self.channel_filter_high_hz
                                .store(high as i32, Ordering::Relaxed);
                        }
                    }
                }
                if response.drag_stopped() {
                    self.channel_filter_drag_edge = None;
                }

                let y_for_db = |db: f32| {
                    let normalized = ((db - min_dbfs) / (max_dbfs - min_dbfs)).clamp(0.0, 1.0);

                    plot.bottom() - normalized * plot.height()
                };

                // User-defined absolute-frequency markers.
                let first_frequency = spectrum.frequency_at(start_index).unwrap_or(0.0);
                for marker in &self.frequency_markers {
                    let marker_bin = ((marker.frequency_hz as f64 - first_frequency)
                        / spectrum.bin_width_hz)
                        .round() as isize
                        + start_index as isize;
                    if marker_bin >= start_index as isize && marker_bin < end_index as isize {
                        let x = x_for_index(marker_bin as usize);
                        painter.line_segment(
                            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
                            egui::Stroke::new(1.2, egui::Color32::from_rgb(230, 90, 220)),
                        );
                        painter.text(
                            egui::pos2(x + 3.0, plot.top() + 22.0),
                            egui::Align2::LEFT_TOP,
                            format!(
                                "{} {:.4} MHz",
                                marker.label,
                                marker.frequency_hz as f64 / 1_000_000.0
                            ),
                            egui::FontId::monospace(10.0),
                            egui::Color32::from_rgb(255, 150, 240),
                        );
                    }
                }

                // Current spectrum trace, restricted to the visible range.
                let points: Vec<egui::Pos2> = spectrum.magnitudes_dbfs[start_index..end_index]
                    .iter()
                    .enumerate()
                    .map(|(relative_index, db)| {
                        let index = start_index + relative_index;
                        egui::pos2(x_for_index(index), y_for_db(*db))
                    })
                    .collect();

                painter.add(egui::Shape::line(
                    points,
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(50, 220, 150)),
                ));

                // Peak Hold trace, using the same visible FFT-bin range.
                if self.peak_hold.len() == count {
                    let peak_points: Vec<egui::Pos2> = self.peak_hold[start_index..end_index]
                        .iter()
                        .enumerate()
                        .map(|(relative_index, db)| {
                            let index = start_index + relative_index;
                            egui::pos2(x_for_index(index), y_for_db(*db))
                        })
                        .collect();

                    painter.add(egui::Shape::line(
                        peak_points,
                        egui::Stroke::new(1.0, egui::Color32::from_rgb(255, 170, 50)),
                    ));
                }

                // Current-frame peak marker, only when it is in view.
                if let Some((peak_index, peak_frequency, peak_dbfs)) = spectrum.peak() {
                    if (start_index..end_index).contains(&peak_index) {
                        let peak_x = x_for_index(peak_index);

                        painter.line_segment(
                            [
                                egui::pos2(peak_x, plot.top()),
                                egui::pos2(peak_x, plot.bottom()),
                            ],
                            egui::Stroke::new(1.0, egui::Color32::YELLOW),
                        );

                        painter.text(
                            egui::pos2(peak_x, plot.top() + 8.0),
                            egui::Align2::CENTER_TOP,
                            format!(
                                "{:.3} MHz | {:.1} dBFS",
                                peak_frequency / 1_000_000.0,
                                peak_dbfs
                            ),
                            egui::FontId::monospace(10.0),
                            egui::Color32::YELLOW,
                        );
                    }
                }

                // Frequency labels for the currently visible spectrum.
                let start_frequency = spectrum.frequency_at(start_index).unwrap_or(0.0);

                let center_index = start_index + (visible_count - 1) / 2;

                let center_frequency = spectrum.frequency_at(center_index).unwrap_or(0.0);

                let end_frequency = spectrum.frequency_at(end_index - 1).unwrap_or(0.0);

                let labels = [
                    (plot.left(), start_frequency),
                    (plot.center().x, center_frequency),
                    (plot.right(), end_frequency),
                ];

                for (x, frequency) in labels {
                    painter.text(
                        egui::pos2(x, plot.bottom() + 8.0),
                        egui::Align2::CENTER_TOP,
                        format!("{:.3} MHz", frequency / 1_000_000.0),
                        egui::FontId::monospace(10.0),
                        text_color,
                    );
                }

                if let Some(frequency_hz) = hovered_frequency_hz {
                    let frequency = frequency_hz as f64;
                    let first = spectrum.frequency_at(start_index).unwrap_or(0.0);
                    let last = spectrum.frequency_at(end_index - 1).unwrap_or(0.0);
                    if frequency >= first && frequency <= last {
                        let fraction = ((frequency - first) / (last - first).max(1.0)) as f32;
                        let x = plot.left() + fraction * plot.width();
                        painter.line_segment(
                            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
                            egui::Stroke::new(1.0, egui::Color32::WHITE),
                        );
                        painter.text(
                            egui::pos2(x, plot.bottom() - 4.0),
                            egui::Align2::CENTER_BOTTOM,
                            format!("{:.6} MHz", frequency / 1_000_000.0),
                            egui::FontId::monospace(10.0),
                            egui::Color32::WHITE,
                        );
                    }
                }

                let visible_span_hz = (visible_count - 1) as f64 * spectrum.bin_width_hz;

                ui.label(format!(
                    "Visible bandwidth: {:.3} kHz",
                    visible_span_hz / 1_000.0
                ));
            }
        } else {
            painter.text(
                plot.center(),
                egui::Align2::CENTER_CENTER,
                "Waiting for IQ samples...",
                egui::FontId::proportional(16.0),
                text_color,
            );
        }

        self.cursor_frequency_hz = hovered_frequency_hz;
        if let Some(frequency_hz) = clicked_frequency_hz {
            self.request_tune(frequency_hz);
        }

        ui.horizontal(|ui| {
            ui.label("Click spectrum to tune | Y axis: dBFS | X axis: Frequency");
            ui.separator();

            ui.colored_label(egui::Color32::from_rgb(50, 220, 150), "● Live");

            ui.colored_label(egui::Color32::from_rgb(255, 170, 50), "● Peak Hold");
        });

        // Full-band frequency navigator for the RTL2832U/R828D receiver.
        ui.separator();
        ui.label("Frequency Navigator — 25 MHz to 1760 MHz");

        let mut frequency_mhz = self.config.center_frequency.0 as f64 / 1_000_000.0;
        let slider_response = ui.add(
            egui::Slider::new(&mut frequency_mhz, 25.0..=1_760.0)
                .step_by((self.tune_step_hz as f64 / 1_000_000.0).max(0.000001))
                .suffix(" MHz")
                .show_value(true),
        );

        if slider_response.changed() {
            self.config.center_frequency.0 = (frequency_mhz * 1_000_000.0).round().clamp(
                MIN_TUNABLE_FREQUENCY_HZ as f64,
                MAX_TUNABLE_FREQUENCY_HZ as f64,
            ) as u64;
        }

        // Commit the hardware tune once the slider drag ends, not every frame.
        if (slider_response.drag_stopped() || slider_response.lost_focus())
            && self.state == ReceiverState::Running
        {
            self.request_tune(self.config.center_frequency.0);
        }

        ui.horizontal_wrapped(|ui| {
            ui.label("Band preset:");
            let preset_label=if self.selected_band_preset<BAND_PRESETS.len(){BAND_PRESETS[self.selected_band_preset].name}else{"Select band…"};
            egui::ComboBox::from_id_salt("rustsdr_band_preset").selected_text(preset_label).show_ui(ui,|ui|{
                for (index,preset) in BAND_PRESETS.iter().enumerate(){if ui.selectable_value(&mut self.selected_band_preset,index,preset.name).clicked(){
                    if self.source_mode==ReceiverSourceMode::Recording { self.error=Some("Band presets cannot retune a recording playback source.".into()); return; }
                    self.config.center_frequency.0=preset.tune_hz;
                    let preset_mode=match preset.name{"FM Broadcast"=>Some(DemodulationMode::Wfm),"Airband"=>Some(DemodulationMode::Am),"Marine VHF"=>Some(DemodulationMode::Nfm),_=>None};
                    if self.state!=ReceiverState::Running { if let Some(mode)=preset_mode { self.demodulation_mode=mode; } }
                    else if preset_mode.is_some_and(|mode|mode!=self.demodulation_mode) { self.error=Some("Stop and restart the receiver to apply the preset's demodulation mode.".into()); }
                    self.scan_start_hz=preset.start_hz;self.scan_end_hz=preset.end_hz;
                    if self.state==ReceiverState::Running&&!self.recording_active{self.request_tune(preset.tune_hz);}
                }}
            });
            ui.label("Bookmark name:");ui.add(egui::TextEdit::singleline(&mut self.bookmark_name).desired_width(110.0));
            if ui.button("★ Save current").clicked(){self.add_current_bookmark();}
        });
        if !self.bookmarks.is_empty() {
            ui.horizontal_wrapped(|ui|{
            ui.label("Bookmarks:");let mut remove_index=None;
            let items:Vec<(usize,String,u64,String)>=self.bookmarks.iter().enumerate().map(|(i,b)|(i,b.name.clone(),b.frequency_hz,b.mode.clone())).collect();
            for(index,name,frequency_hz,mode)in items{if ui.button(format!("{} · {:.4} MHz",name,frequency_hz as f64/1e6)).clicked(){
                if self.source_mode==ReceiverSourceMode::Recording { self.error=Some("Bookmarks cannot retune a recording playback source.".into()); }
                else { self.config.center_frequency.0=frequency_hz;let saved_mode=match mode.as_str(){"NFM"=>DemodulationMode::Nfm,"AM"=>DemodulationMode::Am,"SSB-USB"=>DemodulationMode::SsbUsb,"SSB-LSB"=>DemodulationMode::SsbLsb,"CW"=>DemodulationMode::Cw,_=>DemodulationMode::Wfm};
                    if self.state!=ReceiverState::Running {self.demodulation_mode=saved_mode;} else if saved_mode!=self.demodulation_mode {self.error=Some("Bookmark frequency tuned. Stop and restart the receiver to apply its demodulation mode.".into());}
                    if self.state==ReceiverState::Running{self.request_tune(frequency_hz);}}
                }
                if ui.small_button("×").clicked(){remove_index=Some(index);}}
            if let Some(i)=remove_index{self.remove_bookmark(i);}
        });
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "Current: {:.6} MHz",
                self.config.center_frequency.0 as f64 / 1_000_000.0
            ));

            if ui.button("− Step").clicked() {
                let next = self
                    .config
                    .center_frequency
                    .0
                    .saturating_sub(self.tune_step_hz)
                    .max(MIN_TUNABLE_FREQUENCY_HZ);
                self.config.center_frequency.0 = next;
                if self.state == ReceiverState::Running {
                    self.request_tune(next);
                }
            }

            if ui.button("+ Step").clicked() {
                let next = self
                    .config
                    .center_frequency
                    .0
                    .saturating_add(self.tune_step_hz)
                    .min(MAX_TUNABLE_FREQUENCY_HZ);
                self.config.center_frequency.0 = next;
                if self.state == ReceiverState::Running {
                    self.request_tune(next);
                }
            }

            ui.label("Step:");
            egui::ComboBox::from_id_salt("frequency_tune_step")
                .selected_text(match self.tune_step_hz {
                    1_000 => "1 kHz",
                    5_000 => "5 kHz",
                    10_000 => "10 kHz",
                    25_000 => "25 kHz",
                    50_000 => "50 kHz",
                    100_000 => "100 kHz",
                    250_000 => "250 kHz",
                    500_000 => "500 kHz",
                    1_000_000 => "1 MHz",
                    5_000_000 => "5 MHz",
                    10_000_000 => "10 MHz",
                    _ => "Custom",
                })
                .show_ui(ui, |ui| {
                    for (step, label) in [
                        (1_000, "1 kHz"),
                        (5_000, "5 kHz"),
                        (10_000, "10 kHz"),
                        (25_000, "25 kHz"),
                        (50_000, "50 kHz"),
                        (100_000, "100 kHz"),
                        (250_000, "250 kHz"),
                        (500_000, "500 kHz"),
                        (1_000_000, "1 MHz"),
                        (5_000_000, "5 MHz"),
                        (10_000_000, "10 MHz"),
                    ] {
                        ui.selectable_value(&mut self.tune_step_hz, step, label);
                    }
                });
        });
        ui.small("Drag the bar to tune the receiver. Use the step buttons for channel-by-channel tuning.");
        ui.collapsing("Frequency Scanner", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Start MHz");
                let mut start = self.scan_start_hz as f64 / 1e6;
                if ui
                    .add(
                        egui::DragValue::new(&mut start)
                            .speed(0.1)
                            .range(25.0..=1760.0),
                    )
                    .changed()
                {
                    self.scan_start_hz = (start * 1e6) as u64;
                }
                ui.label("End MHz");
                let mut end = self.scan_end_hz as f64 / 1e6;
                if ui
                    .add(
                        egui::DragValue::new(&mut end)
                            .speed(0.1)
                            .range(25.0..=1760.0),
                    )
                    .changed()
                {
                    self.scan_end_hz = (end * 1e6) as u64;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Step kHz");
                let mut step = self.scan_step_hz as f64 / 1e3;
                if ui
                    .add(
                        egui::DragValue::new(&mut step)
                            .speed(1.0)
                            .range(1.0..=2400.0),
                    )
                    .changed()
                {
                    self.scan_step_hz = (step * 1e3) as u64;
                }
                ui.label("Dwell ms");
                ui.add(
                    egui::DragValue::new(&mut self.scan_dwell_ms)
                        .speed(25)
                        .range(50..=60_000),
                );
                ui.label("Threshold");
                ui.add(
                    egui::Slider::new(&mut self.scan_threshold_dbfs, -120.0..=0.0).suffix(" dBFS"),
                );
            });
            ui.horizontal(|ui| {
                let enabled = self.state == ReceiverState::Running
                    && self.source_mode == ReceiverSourceMode::Hardware
                    && !self.recording_active;
                if !self.scanner_active {
                    if ui
                        .add_enabled(enabled, egui::Button::new("▶ Start scan"))
                        .clicked()
                    {
                        self.start_frequency_scan();
                    }
                } else if ui.button("■ Stop scan").clicked() {
                    self.stop_frequency_scan();
                }
                ui.label(if self.scanner_active {
                    "Scanning…"
                } else {
                    "Scanner stopped"
                });
                ui.label(format!("{} detections", self.scan_results.len()));
            });
            if !self.scan_results.is_empty() {
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        let results = self.scan_results.clone();
                        for peak in results {
                            ui.horizontal(|ui| {
                                ui.label(format!("{:.6} MHz", peak.frequency_hz / 1e6));
                                ui.label(format!("{:.1} dBFS", peak.level_dbfs));
                                if ui.small_button("Tune").clicked() {
                                    self.config.center_frequency.0 =
                                        peak.frequency_hz.round() as u64;
                                    self.request_tune(self.config.center_frequency.0);
                                }
                            });
                        }
                    });
            }
        });
    }

    fn signal_analysis_panel(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Signal Analysis & IQ Constellation", |ui| {
            if let Some(spectrum) = &self.spectrum {
                if let Some(m) = spectrum_metrics(spectrum) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("Peak {:.6} MHz", m.peak_frequency_hz / 1e6));
                        ui.label(format!("{:.1} dBFS", m.peak_level_dbfs));
                        ui.label(format!("Noise {:.1} dBFS", m.noise_floor_dbfs));
                        ui.label(format!("Peak/noise {:.1} dB", m.peak_to_noise_db));
                        ui.label(format!(
                            "BW −20 dB {:.1} kHz",
                            m.occupied_bandwidth_20db_hz / 1e3
                        ));
                    });
                }
                ui.label(format!("Detected peaks: {}", self.detected_peaks.len()));
                egui::ScrollArea::vertical()
                    .max_height(100.0)
                    .show(ui, |ui| {
                        for p in &self.detected_peaks {
                            ui.label(format!(
                                "{:.6} MHz  {:.1} dBFS",
                                p.frequency_hz / 1e6,
                                p.level_dbfs
                            ));
                        }
                    });
            } else {
                ui.label("Start a receiver to analyze IQ and spectrum data.");
            }
            if let Some(iq) = &self.iq_analysis {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("IQ samples {}", iq.sample_count));
                    ui.label(format!("DC I/Q {:.3}/{:.3}", iq.dc_i, iq.dc_q));
                    ui.label(format!("RMS {:.3}", iq.rms_magnitude));
                    ui.label(format!("Peak {:.3}", iq.peak_magnitude));
                });
                let side = ui.available_width().min(260.0).max(150.0);
                let (response, painter) =
                    ui.allocate_painter(egui::vec2(side, side), egui::Sense::hover());
                let rect = response.rect;
                painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(10, 16, 25));
                let c = rect.center();
                let r = rect.width().min(rect.height()) * 0.43;
                painter.circle_stroke(c, r, egui::Stroke::new(1.0, egui::Color32::DARK_GRAY));
                painter.line_segment(
                    [egui::pos2(c.x - r, c.y), egui::pos2(c.x + r, c.y)],
                    egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
                );
                painter.line_segment(
                    [egui::pos2(c.x, c.y - r), egui::pos2(c.x, c.y + r)],
                    egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
                );
                for p in &iq.points {
                    painter.circle_filled(
                        egui::pos2(c.x + p[0] * r, c.y - p[1] * r),
                        1.5,
                        egui::Color32::from_rgb(65, 210, 155),
                    );
                }
            }
        });
    }

    // ---------------------------------------------------------
    // WATERFALL PLACEHOLDER
    // ---------------------------------------------------------

    fn waterfall_panel(&mut self, ui: &mut egui::Ui) {
        let mut history_changed = false;
        let mut palette_changed = false;

        ui.horizontal_wrapped(|ui| {
            ui.heading("Waterfall");

            ui.label("History:");

            egui::ComboBox::from_id_salt("waterfall_history")
                .selected_text(format!("{:.0} seconds", self.waterfall_seconds))
                .show_ui(ui, |ui| {
                    for seconds in WATERFALL_SECONDS_OPTIONS {
                        if ui
                            .selectable_value(
                                &mut self.waterfall_seconds,
                                seconds,
                                format!("{seconds:.0} seconds"),
                            )
                            .changed()
                        {
                            history_changed = true;
                        }
                    }
                });

            ui.label("Palette:");

            egui::ComboBox::from_id_salt("waterfall_palette")
                .selected_text(self.waterfall_palette.label())
                .show_ui(ui, |ui| {
                    for palette in [
                        WaterfallPalette::Classic,
                        WaterfallPalette::Thermal,
                        WaterfallPalette::Grayscale,
                    ] {
                        if ui
                            .selectable_value(&mut self.waterfall_palette, palette, palette.label())
                            .changed()
                        {
                            palette_changed = true;
                        }
                    }
                });

            if ui.button("Clear Waterfall").clicked() {
                self.clear_waterfall(ui.ctx());
            }
        });

        // Each row represents one FFT frame. Calculate the frame rate
        // from the active sample rate and FFT size.
        let rows_per_second = self.config.sample_rate.0 as f64 / self.fft_size as f64;

        let new_height = (self.waterfall_seconds as f64 * rows_per_second)
            .round()
            .clamp(1.0, 4096.0) as usize;

        let old_height = self.waterfall_height;
        self.resize_waterfall_history(new_height);
        let history_resized = old_height != self.waterfall_height;

        if history_changed
            || history_resized
            || palette_changed
            || self.waterfall_render_min_dbfs != self.min_dbfs
            || self.waterfall_render_max_dbfs != self.max_dbfs
        {
            self.upload_waterfall_texture(ui.ctx());
        }

        let row_period_ms = self.fft_size as f64 * 1000.0 / self.config.sample_rate.0.max(1) as f64;

        ui.horizontal(|ui| {
            ui.label(format!(
                "{:.1}s history",
                self.waterfall_height as f64 * row_period_ms / 1000.0
            ));
            ui.separator();
            ui.label(format!("1 row = {:.2} ms", row_period_ms));
            ui.separator();
            ui.label("Older ↑");
            ui.separator();
            ui.label("Newest ↓");
        });

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), self.waterfall_plot_height),
            egui::Sense::hover(),
        );

        let rect = response.rect;

        painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(12, 19, 29));

        if let Some(texture) = &self.waterfall_texture {
            let full_bin_count = self
                .spectrum
                .as_ref()
                .map(Spectrum::len)
                .unwrap_or(self.fft_size);

            let visible_bins = ((full_bin_count as f32 / self.zoom_factor).round() as usize)
                .clamp(2, full_bin_count);

            let maximum_start = full_bin_count - visible_bins;
            let centered_start = maximum_start as f32 / 2.0;
            let pan_offset = self.pan_position.clamp(-1.0, 1.0) * centered_start;

            let start_index = (centered_start + pan_offset)
                .round()
                .clamp(0.0, maximum_start as f32) as usize;

            let end_index = start_index + visible_bins;

            let uv = egui::Rect::from_min_max(
                egui::pos2(start_index as f32 / full_bin_count as f32, 0.0),
                egui::pos2(end_index as f32 / full_bin_count as f32, 1.0),
            );

            painter.image(texture.id(), rect, uv, egui::Color32::WHITE);

            if let Some(spectrum) = &self.spectrum {
                let first_frequency = spectrum.frequency_at(start_index).unwrap_or(0.0);
                let last_frequency = spectrum.frequency_at(end_index - 1).unwrap_or(0.0);
                let span = (last_frequency - first_frequency).max(1.0);
                let center = self.config.center_frequency.0 as f64;
                let low = center + self.channel_filter_low_hz.load(Ordering::Relaxed) as f64;
                let high = center + self.channel_filter_high_hz.load(Ordering::Relaxed) as f64;
                if high >= first_frequency && low <= last_frequency {
                    let x1 = rect.left()
                        + (((low - first_frequency) / span) as f32).clamp(0.0, 1.0) * rect.width();
                    let x2 = rect.left()
                        + (((high - first_frequency) / span) as f32).clamp(0.0, 1.0) * rect.width();
                    let enabled = self.channel_filter_enabled.load(Ordering::Relaxed);
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(x1.min(x2), rect.top()),
                            egui::pos2(x1.max(x2), rect.bottom()),
                        ),
                        0.0,
                        if enabled {
                            egui::Color32::from_rgba_unmultiplied(40, 145, 230, 28)
                        } else {
                            egui::Color32::from_rgba_unmultiplied(150, 150, 150, 14)
                        },
                    );
                    let edge_color = if enabled {
                        egui::Color32::from_rgb(80, 180, 255)
                    } else {
                        egui::Color32::from_gray(130)
                    };
                    for x in [x1, x2] {
                        painter.line_segment(
                            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                            egui::Stroke::new(1.5, edge_color),
                        );
                    }
                }
                let first_frequency = spectrum.frequency_at(start_index).unwrap_or(0.0);
                let last_frequency = spectrum.frequency_at(end_index - 1).unwrap_or(0.0);
                let frequency_span = (last_frequency - first_frequency).max(1.0);
                for marker in &self.frequency_markers {
                    let frequency = marker.frequency_hz as f64;
                    if frequency >= first_frequency && frequency <= last_frequency {
                        let fraction = ((frequency - first_frequency) / frequency_span) as f32;
                        let x = rect.left() + fraction * rect.width();
                        painter.line_segment(
                            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                            egui::Stroke::new(1.0, egui::Color32::from_rgb(255, 100, 230)),
                        );
                    }
                }
            }

            // Time-axis guide lines.
            let guide_color = egui::Color32::from_rgba_unmultiplied(230, 230, 230, 90);

            for fraction in [0.0_f32, 0.5, 1.0] {
                let y = rect.top() + rect.height() * fraction;

                painter.line_segment(
                    [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                    egui::Stroke::new(1.0, guide_color),
                );
            }

            let history_seconds = self.waterfall_height as f64 * row_period_ms / 1000.0;

            painter.text(
                rect.left_top() + egui::vec2(6.0, 5.0),
                egui::Align2::LEFT_TOP,
                format!("-{history_seconds:.1}s"),
                egui::FontId::monospace(10.0),
                egui::Color32::WHITE,
            );

            painter.text(
                egui::pos2(rect.left() + 6.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                format!("-{:.1}s", history_seconds / 2.0),
                egui::FontId::monospace(10.0),
                egui::Color32::WHITE,
            );

            painter.text(
                rect.left_bottom() + egui::vec2(6.0, -5.0),
                egui::Align2::LEFT_BOTTOM,
                "Now",
                egui::FontId::monospace(10.0),
                egui::Color32::WHITE,
            );
        } else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Start the receiver to build waterfall history",
                egui::FontId::proportional(14.0),
                egui::Color32::GRAY,
            );
        }

        // Frequency scale follows spectrum zoom and pan.
        ui.horizontal(|ui| {
            if let Some(spectrum) = &self.spectrum {
                let count = spectrum.len();

                if count > 1 {
                    let visible_bins =
                        ((count as f32 / self.zoom_factor).round() as usize).clamp(2, count);

                    let maximum_start = count - visible_bins;
                    let centered_start = maximum_start as f32 / 2.0;
                    let pan_offset = self.pan_position.clamp(-1.0, 1.0) * centered_start;

                    let start_index = (centered_start + pan_offset)
                        .round()
                        .clamp(0.0, maximum_start as f32)
                        as usize;

                    let end_index = start_index + visible_bins;

                    let start_hz = spectrum.frequency_at(start_index).unwrap_or(0.0);
                    let end_hz = spectrum.frequency_at(end_index - 1).unwrap_or(0.0);

                    ui.label(format!("{:.3} MHz", start_hz / 1_000_000.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(format!("{:.3} MHz", end_hz / 1_000_000.0));
                    });
                }
            } else {
                ui.label("Frequency history");
            }
        });

        // Intensity legend.
        ui.horizontal(|ui| {
            ui.label("Low");

            let legend_width = ui.available_width().max(100.0);
            let (legend_rect, _) =
                ui.allocate_exact_size(egui::vec2(legend_width, 12.0), egui::Sense::hover());

            let legend_painter = ui.painter().clone();
            let segments = 64;
            let segment_width = legend_rect.width() / segments as f32;

            for index in 0..segments {
                let fraction = index as f32 / (segments - 1) as f32;
                let color = waterfall_color(
                    self.min_dbfs + fraction * (self.max_dbfs - self.min_dbfs),
                    self.min_dbfs,
                    self.max_dbfs,
                    self.waterfall_palette,
                );

                let segment = egui::Rect::from_min_size(
                    egui::pos2(
                        legend_rect.left() + index as f32 * segment_width,
                        legend_rect.top(),
                    ),
                    egui::vec2(segment_width + 1.0, legend_rect.height()),
                );

                legend_painter.rect_filled(segment, 0.0, color);
            }

            ui.label("High");
        });
    }
}

/// Feed mono 48 kHz samples to the selected native output device.
/// Linear interpolation adapts the DSP rate to the device's native sample rate.
fn fill_audio_output(
    output: &mut [f32],
    channels: usize,
    output_sample_rate: u32,
    queue: &Arc<Mutex<VecDeque<f32>>>,
    phase: &mut f64,
) {
    if channels == 0 || output_sample_rate == 0 {
        output.fill(0.0);
        return;
    }

    let Ok(mut samples) = queue.lock() else {
        output.fill(0.0);
        return;
    };

    let step = FM_AUDIO_SAMPLE_RATE as f64 / output_sample_rate as f64;

    for frame in output.chunks_mut(channels) {
        while *phase >= 1.0 {
            if samples.len() > 1 {
                samples.pop_front();
                *phase -= 1.0;
            } else {
                *phase = 0.0;
                break;
            }
        }

        let current = samples.front().copied().unwrap_or(0.0);
        let next = samples.get(1).copied().unwrap_or(current);
        let value =
            (current as f64 + (next as f64 - current as f64) * (*phase).clamp(0.0, 1.0)) as f32;

        for channel in frame {
            *channel = value;
        }

        *phase += step;
    }
}

/// Convert a dBFS value into a waterfall heat-map color.
fn waterfall_color(
    dbfs: f32,
    min_dbfs: f32,
    max_dbfs: f32,
    palette: WaterfallPalette,
) -> egui::Color32 {
    let range = (max_dbfs - min_dbfs).max(1.0);
    let value = ((dbfs - min_dbfs) / range).clamp(0.0, 1.0);

    let stops: &[(f32, egui::Color32)] = match palette {
        WaterfallPalette::Classic => &[
            (0.00, egui::Color32::from_rgb(3, 5, 18)),
            (0.20, egui::Color32::from_rgb(15, 25, 110)),
            (0.42, egui::Color32::from_rgb(0, 160, 220)),
            (0.65, egui::Color32::from_rgb(20, 210, 120)),
            (0.82, egui::Color32::from_rgb(245, 220, 35)),
            (1.00, egui::Color32::from_rgb(245, 45, 25)),
        ],
        WaterfallPalette::Thermal => &[
            (0.00, egui::Color32::from_rgb(0, 0, 0)),
            (0.25, egui::Color32::from_rgb(75, 0, 110)),
            (0.50, egui::Color32::from_rgb(210, 20, 35)),
            (0.75, egui::Color32::from_rgb(255, 145, 0)),
            (1.00, egui::Color32::from_rgb(255, 255, 190)),
        ],
        WaterfallPalette::Grayscale => {
            &[(0.00, egui::Color32::BLACK), (1.00, egui::Color32::WHITE)]
        }
    };

    for pair in stops.windows(2) {
        let (left_position, left_color) = pair[0];
        let (right_position, right_color) = pair[1];

        if value <= right_position {
            let t = ((value - left_position) / (right_position - left_position)).clamp(0.0, 1.0);

            let lerp = |a: u8, b: u8| -> u8 {
                (a as f32 + (b as f32 - a as f32) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };

            return egui::Color32::from_rgb(
                lerp(left_color.r(), right_color.r()),
                lerp(left_color.g(), right_color.g()),
                lerp(left_color.b(), right_color.b()),
            );
        }
    }

    stops[stops.len() - 1].1
}

/// Accumulates incoming IQ bytes without shifting the buffer after
/// every FFT frame.
struct IqBuffer {
    bytes: Vec<u8>,
    offset: usize,
}

impl IqBuffer {
    fn new(frame_bytes: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(frame_bytes * 4),
            offset: 0,
        }
    }

    fn push(&mut self, data: &[u8], frame_bytes: usize) {
        // Reclaim consumed space occasionally. This avoids the repeated
        // memmove caused by Vec::drain(..) for every frame.
        if self.offset > 0 && (self.offset >= frame_bytes * 4 || self.offset == self.bytes.len()) {
            let remaining = self.bytes.len() - self.offset;
            self.bytes.copy_within(self.offset.., 0);
            self.bytes.truncate(remaining);
            self.offset = 0;
        }

        self.bytes.extend_from_slice(data);
    }

    fn next_frame(&self, frame_bytes: usize) -> Option<&[u8]> {
        let available = self.bytes.len().saturating_sub(self.offset);

        if available < frame_bytes {
            return None;
        }

        Some(&self.bytes[self.offset..self.offset + frame_bytes])
    }

    fn consume_frame(&mut self, frame_bytes: usize) {
        self.offset += frame_bytes;

        if self.offset >= self.bytes.len() {
            self.bytes.clear();
            self.offset = 0;
        }
    }
}

// -------------------------------------------------------------
// OPTIONAL EXPERIMENTAL IQ CHANNEL FILTER
// -------------------------------------------------------------

#[derive(Clone, Copy)]
struct BiquadCoefficients {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

struct BiquadState {
    coefficients: BiquadCoefficients,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl BiquadState {
    fn low_pass(sample_rate_hz: f32, cutoff_hz: f32, q: f32) -> Self {
        let omega = 2.0 * std::f32::consts::PI * cutoff_hz / sample_rate_hz;
        let cosine = omega.cos();
        let alpha = omega.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        let coefficients = BiquadCoefficients {
            b0: ((1.0 - cosine) * 0.5) / a0,
            b1: (1.0 - cosine) / a0,
            b2: ((1.0 - cosine) * 0.5) / a0,
            a1: (-2.0 * cosine) / a0,
            a2: (1.0 - alpha) / a0,
        };
        Self {
            coefficients,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let c = self.coefficients;
        let output =
            c.b0 * input + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = input;
        self.y2 = self.y1;
        self.y1 = output;
        output
    }

    fn clear(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }
}

struct ChannelFilter {
    sample_rate_hz: f32,
    low_hz: i32,
    high_hz: i32,
    nco_cos: f32,
    nco_sin: f32,
    step_cos: f32,
    step_sin: f32,
    oscillator_count: usize,
    i_stages: [BiquadState; 2],
    q_stages: [BiquadState; 2],
    configured: bool,
}

impl ChannelFilter {
    fn new(sample_rate_hz: f32) -> Self {
        Self {
            sample_rate_hz,
            low_hz: i32::MIN,
            high_hz: i32::MIN,
            nco_cos: 1.0,
            nco_sin: 0.0,
            step_cos: 1.0,
            step_sin: 0.0,
            oscillator_count: 0,
            i_stages: [
                BiquadState::low_pass(sample_rate_hz, 20_000.0, 0.541_196_1),
                BiquadState::low_pass(sample_rate_hz, 20_000.0, 1.306_563),
            ],
            q_stages: [
                BiquadState::low_pass(sample_rate_hz, 20_000.0, 0.541_196_1),
                BiquadState::low_pass(sample_rate_hz, 20_000.0, 1.306_563),
            ],
            configured: false,
        }
    }

    fn configure(&mut self, low_hz: i32, high_hz: i32) {
        let half_rate = self.sample_rate_hz * 0.5;
        let low = (low_hz as f32).clamp(-half_rate + 2_500.0, half_rate - 5_000.0);
        let high = (high_hz as f32).clamp(low + 5_000.0, half_rate - 2_500.0);
        let bandwidth = (high - low).clamp(5_000.0, self.sample_rate_hz - 10_000.0);
        let center = (low + high) * 0.5;
        // The 0.42 factor leaves a transition margin before the selected edges.
        let cutoff = (bandwidth * 0.42).clamp(1_000.0, self.sample_rate_hz * 0.45);
        self.i_stages = [
            BiquadState::low_pass(self.sample_rate_hz, cutoff, 0.541_196_1),
            BiquadState::low_pass(self.sample_rate_hz, cutoff, 1.306_563),
        ];
        self.q_stages = [
            BiquadState::low_pass(self.sample_rate_hz, cutoff, 0.541_196_1),
            BiquadState::low_pass(self.sample_rate_hz, cutoff, 1.306_563),
        ];
        let increment = 2.0 * std::f32::consts::PI * center / self.sample_rate_hz;
        self.step_cos = increment.cos();
        self.step_sin = increment.sin();
        self.low_hz = low_hz;
        self.high_hz = high_hz;
        self.nco_cos = 1.0;
        self.nco_sin = 0.0;
        self.oscillator_count = 0;
        self.configured = true;
    }

    fn process_iq_u8(&mut self, input: &[u8], low_hz: i32, high_hz: i32) -> Vec<u8> {
        if input.len() < 2 {
            return input.to_vec();
        }
        if !self.configured || self.low_hz != low_hz || self.high_hz != high_hz {
            self.configure(low_hz, high_hz);
        }

        let mut output = Vec::with_capacity(input.len());
        for pair in input.chunks_exact(2) {
            let i = (pair[0] as f32 - 127.5) / 127.5;
            let q = (pair[1] as f32 - 127.5) / 127.5;
            let cosine = self.nco_cos;
            let sine = self.nco_sin;

            // Shift the selected passband midpoint to DC before low-pass filtering.
            let mut filtered_i = i * cosine + q * sine;
            let mut filtered_q = q * cosine - i * sine;
            for stage in &mut self.i_stages {
                filtered_i = stage.process(filtered_i);
            }
            for stage in &mut self.q_stages {
                filtered_q = stage.process(filtered_q);
            }

            let next_cos = cosine * self.step_cos - sine * self.step_sin;
            let next_sin = sine * self.step_cos + cosine * self.step_sin;
            self.nco_cos = next_cos;
            self.nco_sin = next_sin;
            self.oscillator_count += 1;
            if self.oscillator_count >= 4096 {
                let magnitude = (self.nco_cos * self.nco_cos + self.nco_sin * self.nco_sin).sqrt();
                if magnitude > 0.0 {
                    self.nco_cos /= magnitude;
                    self.nco_sin /= magnitude;
                }
                self.oscillator_count = 0;
            }

            output.push((filtered_i.mul_add(127.5, 127.5).round().clamp(0.0, 255.0)) as u8);
            output.push((filtered_q.mul_add(127.5, 127.5).round().clamp(0.0, 255.0)) as u8);
        }
        output
    }

    fn reset(&mut self) {
        self.nco_cos = 1.0;
        self.nco_sin = 0.0;
        self.oscillator_count = 0;
        for stage in self.i_stages.iter_mut().chain(self.q_stages.iter_mut()) {
            stage.clear();
        }
    }

    fn reset_if_disabled(&mut self) {
        if self.configured {
            self.reset();
        }
    }
}

#[cfg(test)]
mod channel_filter_tests {
    use super::ChannelFilter;

    #[test]
    fn preserves_iq_pair_count_and_output_range() {
        let mut filter = ChannelFilter::new(2_400_000.0);
        let input = vec![128_u8; 4096];
        let output = filter.process_iq_u8(&input, -100_000, 100_000);
        assert_eq!(output.len(), input.len());
        assert!(output.iter().any(|sample| *sample != 0));
    }

    #[test]
    fn reconfigures_for_asymmetric_edges() {
        let mut filter = ChannelFilter::new(2_400_000.0);
        let input = vec![128_u8; 2048];
        let _ = filter.process_iq_u8(&input, -40_000, 120_000);
        assert_eq!(filter.low_hz, -40_000);
        assert_eq!(filter.high_hz, 120_000);
    }

    #[test]
    fn attenuates_a_tone_outside_the_selected_channel() {
        let sample_rate = 2_400_000.0_f32;
        let mut filter = ChannelFilter::new(sample_rate);
        let mut input = Vec::with_capacity(48_000 * 2);
        for n in 0..48_000 {
            let phase = 2.0 * std::f32::consts::PI * 100_000.0 * n as f32 / sample_rate;
            let i = 0.5 * phase.cos();
            let q = 0.5 * phase.sin();
            input.push((127.5 + 127.5 * i).round() as u8);
            input.push((127.5 + 127.5 * q).round() as u8);
        }
        let output = filter.process_iq_u8(&input, -25_000, 25_000);
        let rms = output
            .chunks_exact(2)
            .skip(5_000)
            .map(|pair| {
                let i = (pair[0] as f32 - 127.5) / 127.5;
                let q = (pair[1] as f32 - 127.5) / 127.5;
                i * i + q * q
            })
            .sum::<f32>()
            / (output.len() / 2 - 5_000) as f32;
        assert!(rms.sqrt() < 0.08, "out-of-band RMS was {}", rms.sqrt());
    }
}

// -------------------------------------------------------------
// BACKGROUND RECEIVER WORKER
// -------------------------------------------------------------

fn run_receiver(
    backend: &dyn SdrBackend,
    device_index: Option<usize>,
    playback_path: Option<String>,
    device_name: Option<String>,
    source_mode: ReceiverSourceMode,
    playback_speed: f64,
    config: ReceiverConfig,
    demodulation_mode: DemodulationMode,
    nfm_bandwidth: NfmBandwidth,
    am_bandwidth: AmBandwidth,
    ssb_bandwidth: SsbBandwidth,
    stop: Arc<AtomicBool>,
    command_rx: Receiver<ReceiverCommand>,
    audio_enabled: Arc<AtomicBool>,
    audio_queue: Arc<Mutex<VecDeque<f32>>>,
    bfo_frequency_hz: Arc<AtomicI32>,
    ssb_agc_enabled: Arc<AtomicBool>,
    am_agc_enabled: Arc<AtomicBool>,
    am_sync_detection_enabled: Arc<AtomicBool>,
    audio_squelch_enabled: Arc<AtomicBool>,
    audio_squelch_threshold_dbfs: Arc<AtomicI32>,
    rf_squelch_enabled: Arc<AtomicBool>,
    rf_squelch_threshold_dbfs: Arc<AtomicI32>,
    channel_level_dbfs_x10: Arc<AtomicI32>,
    afc_enabled: Arc<AtomicBool>,
    afc_offset_hz: Arc<AtomicI32>,
    channel_filter_enabled: Arc<AtomicBool>,
    channel_filter_low_hz: Arc<AtomicI32>,
    channel_filter_high_hz: Arc<AtomicI32>,
    fft_size_shared: Arc<AtomicUsize>,
    fft_averages_shared: Arc<AtomicUsize>,
    tx: &SyncSender<StreamMessage>,
) -> Result<(), String> {
    let mut input = match source_mode {
        ReceiverSourceMode::Hardware => {
            let index = device_index.ok_or_else(|| "No hardware device selected".to_string())?;
            println!(
                "[HARDWARE] Opening device using backend: {}",
                backend.name()
            );
            IqInput::Hardware(backend.open_stream(index, config)?)
        }
        ReceiverSourceMode::Recording => {
            let path = playback_path.ok_or_else(|| "No recording path supplied".to_string())?;
            let mut playback = RealtimeIqPlayback::open(&path).map_err(|e| e.to_string())?;
            playback
                .set_speed(playback_speed)
                .map_err(|e| e.to_string())?;
            println!("[RECORDING] Playing {path} at {playback_speed:.2}x");
            IqInput::Recording(playback)
        }
    };

    println!("[IQ] Input stream started");
    let mut recording_writer: Option<IqRecordingWriter<BufWriter<File>>> = None;

    let mut active_fft_size = fft_size_shared.load(Ordering::Relaxed).clamp(1024, 65_536);
    let mut processor = SpectrumProcessor::new(active_fft_size)?;
    let mut spectrum_averager = SpectrumAverager::new(fft_averages_shared.load(Ordering::Relaxed));
    let mut wfm_demodulator =
        if config.sample_rate.0 == 2_400_000 && demodulation_mode == DemodulationMode::Wfm {
            Some(WfmDemodulator::new(config.sample_rate.0 as f32)?)
        } else {
            None
        };
    let mut nfm_demodulator =
        if config.sample_rate.0 == 2_400_000 && demodulation_mode == DemodulationMode::Nfm {
            Some(NfmDemodulator::new(
                config.sample_rate.0 as f32,
                nfm_bandwidth,
            )?)
        } else {
            None
        };
    let mut am_demodulator =
        if config.sample_rate.0 == 2_400_000 && demodulation_mode == DemodulationMode::Am {
            Some(AmDemodulator::with_bandwidth(
                config.sample_rate.0 as f32,
                am_bandwidth,
            )?)
        } else {
            None
        };
    let ssb_sideband = match demodulation_mode {
        DemodulationMode::SsbUsb => Some(SsbSideband::Usb),
        DemodulationMode::SsbLsb => Some(SsbSideband::Lsb),
        DemodulationMode::Cw => Some(SsbSideband::Usb),
        _ => None,
    };
    let mut ssb_demodulator = if config.sample_rate.0 == 2_400_000 {
        ssb_sideband
            .map(|sideband| {
                SsbDemodulator::with_bandwidth(config.sample_rate.0 as f32, sideband, ssb_bandwidth)
            })
            .transpose()?
    } else {
        None
    };
    let mut was_audio_enabled = false;
    let mut squelch_gain = 0.0_f32;
    let mut squelch_open = false;
    let mut rf_gate_gain = 0.0_f32;
    let mut rf_gate_open = false;
    let mut iq_buffer = IqBuffer::new(active_fft_size * 2);
    let mut frequency_scanner: Option<FrequencyScanner> = None;
    let mut current_center_frequency_hz = config.center_frequency.0;
    let mut afc_correction_hz = 0_i64;
    let mut afc_smoothed_offset_hz = 0.0_f32;
    let mut afc_last_update = Instant::now();
    let mut channel_filter = ChannelFilter::new(config.sample_rate.0 as f32);

    let mut processed_frames = 0_u64;
    let mut total_processing_time = Duration::ZERO;
    let mut measurement_start = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        let requested_fft_size = fft_size_shared.load(Ordering::Relaxed);
        if requested_fft_size != active_fft_size && is_supported_fft_size(requested_fft_size) {
            active_fft_size = requested_fft_size;
            processor = SpectrumProcessor::new(active_fft_size)?;
            iq_buffer = IqBuffer::new(active_fft_size * 2);
            spectrum_averager.reset();
        }
        spectrum_averager.set_averages(fft_averages_shared.load(Ordering::Relaxed));
        let frame_bytes = active_fft_size * 2;
        // Apply queued tuning commands between IQ reads. The rs-rtl control
        // handle performs the frequency change while streaming remains active.
        loop {
            match command_rx.try_recv() {
                Ok(ReceiverCommand::Tune(frequency_hz)) => {
                    if recording_writer.is_some() || input.is_recording_file() {
                        let _ = tx.send(StreamMessage::Error(
                            "Tuning is disabled while recording or playing a recording.".into(),
                        ));
                        continue;
                    }
                    if frequency_scanner.take().is_some() {
                        let _ = tx.try_send(StreamMessage::ScanStopped);
                    }
                    input.tune(frequency_hz)?;
                    spectrum_averager.reset();
                    iq_buffer = IqBuffer::new(frame_bytes);
                    current_center_frequency_hz = frequency_hz;
                    afc_correction_hz = 0;
                    afc_smoothed_offset_hz = 0.0;
                    afc_last_update = Instant::now();
                    afc_offset_hz.store(0, Ordering::Relaxed);
                    if let Some(demodulator) = &mut wfm_demodulator {
                        demodulator.reset();
                    }
                    if let Some(demodulator) = &mut nfm_demodulator {
                        demodulator.reset();
                    }
                    if let Some(demodulator) = &mut am_demodulator {
                        demodulator.reset();
                    }
                    if let Some(demodulator) = &mut ssb_demodulator {
                        demodulator.reset();
                    }
                    channel_filter.reset();
                    if let Ok(mut queue) = audio_queue.lock() {
                        queue.clear();
                    }
                    squelch_gain = 0.0;
                    squelch_open = false;
                    rf_gate_gain = 0.0;
                    rf_gate_open = false;
                    channel_level_dbfs_x10.store(-1200, Ordering::Relaxed);
                    let _ = tx.send(StreamMessage::Tuned(frequency_hz));
                }
                Ok(ReceiverCommand::StartRecording(path)) => {
                    if frequency_scanner.take().is_some() {
                        let _ = tx.try_send(StreamMessage::ScanStopped);
                    }
                    if input.is_recording_file() {
                        let _ = tx.send(StreamMessage::Error(
                            "Cannot record from a recording playback source.".into(),
                        ));
                        continue;
                    }
                    if recording_writer.is_some() {
                        continue;
                    }
                    if afc_correction_hz != 0 {
                        input.tune(current_center_frequency_hz)?;
                        afc_correction_hz = 0;
                        afc_smoothed_offset_hz = 0.0;
                        afc_offset_hz.store(0, Ordering::Relaxed);
                    }
                    let mut metadata =
                        IqRecordingMetadata::new(current_center_frequency_hz, config.sample_rate.0);
                    metadata.gain_db = config.gain_db;
                    metadata.device_name = device_name.clone();
                    match IqRecordingWriter::create(&path, &metadata) {
                        Ok(writer) => {
                            recording_writer = Some(writer);
                            let _ = tx.send(StreamMessage::Recording(true));
                            println!("[RECORDING] Started: {path}");
                        }
                        Err(error) => {
                            let _ = tx.send(StreamMessage::Error(format!(
                                "Could not start recording: {error}"
                            )));
                        }
                    }
                }
                Ok(ReceiverCommand::StopRecording) => {
                    if let Some(writer) = recording_writer.take() {
                        match writer.finish() {
                            Ok((_file, summary)) => println!(
                                "[RECORDING] Saved {} IQ pairs ({} bytes)",
                                summary.iq_pairs_written, summary.bytes_written
                            ),
                            Err(error) => {
                                let _ = tx.send(StreamMessage::Error(format!(
                                    "Could not finish recording: {error}"
                                )));
                            }
                        }
                        let _ = tx.send(StreamMessage::Recording(false));
                    }
                }
                Ok(ReceiverCommand::StartScan(scan_config)) => {
                    if input.is_recording_file() || recording_writer.is_some() {
                        let _ = tx.send(StreamMessage::Error(
                            "Scanning is unavailable during recording playback or IQ recording."
                                .into(),
                        ));
                        let _ = tx.send(StreamMessage::ScanStopped);
                        continue;
                    }
                    audio_enabled.store(false, Ordering::Relaxed);
                    afc_enabled.store(false, Ordering::Relaxed);
                    afc_correction_hz = 0;
                    afc_smoothed_offset_hz = 0.0;
                    afc_offset_hz.store(0, Ordering::Relaxed);
                    match FrequencyScanner::new(scan_config) {
                        Ok(mut scanner) => {
                            let start_hz = scanner.start();
                            input.tune(start_hz)?;
                            current_center_frequency_hz = start_hz;
                            iq_buffer = IqBuffer::new(frame_bytes);
                            spectrum_averager.reset();
                            frequency_scanner = Some(scanner);
                            let _ = tx.send(StreamMessage::Tuned(start_hz));
                        }
                        Err(error) => {
                            let _ = tx.send(StreamMessage::Error(error));
                            let _ = tx.send(StreamMessage::ScanStopped);
                        }
                    }
                }
                Ok(ReceiverCommand::StopScan) => {
                    if let Some(mut scanner) = frequency_scanner.take() {
                        scanner.stop();
                    }
                    let _ = tx.try_send(StreamMessage::ScanStopped);
                }
                Ok(ReceiverCommand::SetPlaybackSpeed(speed)) => {
                    if let Err(error) = input.set_playback_speed(speed) {
                        let _ = tx.send(StreamMessage::Error(error));
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }

        // Fetch the next chunk from the active hardware stream.
        let chunk = match input.read_chunk()? {
            Some(chunk) => chunk,
            None => break,
        };

        if chunk.is_empty() {
            continue;
        }

        // Record the untouched raw IQ bytes before any filtering or demodulation.
        if let Some(writer) = &mut recording_writer {
            writer
                .write_iq(&chunk)
                .map_err(|e| format!("IQ recording write failed: {e}"))?;
        }

        let afc_mode = matches!(
            demodulation_mode,
            DemodulationMode::Wfm | DemodulationMode::Nfm
        );
        if afc_mode
            && afc_enabled.load(Ordering::Relaxed)
            && !input.is_recording_file()
            && recording_writer.is_none()
        {
            if let Some(offset_hz) = estimate_iq_frequency_offset_hz(&chunk, config.sample_rate.0) {
                // Smooth short-term modulation/audio bias before making a tuner correction.
                afc_smoothed_offset_hz = 0.92 * afc_smoothed_offset_hz + 0.08 * offset_hz;
                afc_offset_hz.store(afc_smoothed_offset_hz.round() as i32, Ordering::Relaxed);

                // Limit update cadence and step size to avoid audible tuning jumps.
                if afc_last_update.elapsed() >= Duration::from_millis(250) {
                    let residual = afc_smoothed_offset_hz;
                    if residual.abs() >= 120.0 {
                        let requested_step = (residual * 0.20).round() as i64;
                        let step = requested_step.clamp(-500, 500);
                        let next_correction = (afc_correction_hz + step).clamp(-25_000, 25_000);
                        let actual_step = next_correction - afc_correction_hz;
                        if actual_step != 0 {
                            let hardware_frequency = (current_center_frequency_hz as i128
                                + next_correction as i128)
                                .clamp(1, u32::MAX as i128)
                                as u32;
                            input.tune(hardware_frequency as u64)?;
                            afc_correction_hz = next_correction;
                            if let Some(demodulator) = &mut wfm_demodulator {
                                demodulator.reset();
                            }
                            if let Some(demodulator) = &mut nfm_demodulator {
                                demodulator.reset();
                            }
                            if let Ok(mut queue) = audio_queue.lock() {
                                queue.clear();
                            }
                        }
                    }
                    afc_last_update = Instant::now();
                }
            }
        } else if !afc_enabled.load(Ordering::Relaxed) {
            afc_offset_hz.store(0, Ordering::Relaxed);
        }

        let audio_now_enabled = audio_enabled.load(Ordering::Relaxed);
        if audio_now_enabled && !was_audio_enabled {
            if let Some(demodulator) = &mut wfm_demodulator {
                demodulator.reset();
            }
            if let Some(demodulator) = &mut nfm_demodulator {
                demodulator.reset();
            }
            if let Some(demodulator) = &mut am_demodulator {
                demodulator.reset();
            }
            if let Some(demodulator) = &mut ssb_demodulator {
                demodulator.reset();
            }
        }
        was_audio_enabled = audio_now_enabled;

        if audio_now_enabled {
            let filtered_iq;
            let audio_iq = if channel_filter_enabled.load(Ordering::Relaxed) {
                let low = channel_filter_low_hz.load(Ordering::Relaxed);
                let high = channel_filter_high_hz.load(Ordering::Relaxed);
                filtered_iq = channel_filter.process_iq_u8(&chunk, low, high);
                filtered_iq.as_slice()
            } else {
                channel_filter.reset_if_disabled();
                chunk.as_slice()
            };

            let audio_result = if let Some(demodulator) = &mut wfm_demodulator {
                demodulator.process_iq_u8(audio_iq)
            } else if let Some(demodulator) = &mut nfm_demodulator {
                demodulator.process_iq_u8(audio_iq)
            } else if let Some(demodulator) = &mut am_demodulator {
                let detection_mode = if am_sync_detection_enabled.load(Ordering::Relaxed) {
                    AmDetectionMode::Synchronous
                } else {
                    AmDetectionMode::Envelope
                };
                demodulator.set_detection_mode(detection_mode);
                demodulator.set_agc_enabled(am_agc_enabled.load(Ordering::Relaxed));
                demodulator.process_iq_u8(audio_iq)
            } else if let Some(demodulator) = &mut ssb_demodulator {
                demodulator.set_bfo_frequency_hz(bfo_frequency_hz.load(Ordering::Relaxed) as f32);
                demodulator.set_agc_enabled(ssb_agc_enabled.load(Ordering::Relaxed));
                demodulator.process_iq_u8(audio_iq)
            } else {
                Ok(Vec::new())
            };

            match audio_result {
                Ok(mut samples) if !samples.is_empty() => {
                    if audio_squelch_enabled.load(Ordering::Relaxed) {
                        let threshold = audio_squelch_threshold_dbfs.load(Ordering::Relaxed) as f32;
                        apply_audio_squelch(
                            &mut samples,
                            threshold,
                            &mut squelch_gain,
                            &mut squelch_open,
                        );
                    } else {
                        squelch_gain = 1.0;
                        squelch_open = true;
                    }

                    if rf_squelch_enabled.load(Ordering::Relaxed) {
                        let measured_level =
                            channel_level_dbfs_x10.load(Ordering::Relaxed) as f32 / 10.0;
                        let threshold = rf_squelch_threshold_dbfs.load(Ordering::Relaxed) as f32;
                        apply_rf_squelch(
                            &mut samples,
                            measured_level,
                            threshold,
                            &mut rf_gate_gain,
                            &mut rf_gate_open,
                        );
                    } else {
                        rf_gate_gain = 1.0;
                        rf_gate_open = true;
                    }
                    if let Ok(mut queue) = audio_queue.lock() {
                        queue.extend(samples);
                        if queue.len() > MAX_AUDIO_QUEUE_SAMPLES {
                            let excess = queue.len() - MAX_AUDIO_QUEUE_SAMPLES;
                            queue.drain(..excess);
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => eprintln!("[AUDIO] {} DSP error: {error}", demodulation_mode.label()),
            }
        }

        iq_buffer.push(&chunk, frame_bytes);

        while !stop.load(Ordering::Relaxed) {
            let processing_start = Instant::now();

            // Process the frame while it is borrowed from the accumulator.
            let spectrum = {
                let Some(iq_frame) = iq_buffer.next_frame(frame_bytes) else {
                    break;
                };

                let raw = processor.process_iq_u8(
                    iq_frame,
                    current_center_frequency_hz as f64,
                    config.sample_rate.0 as f64,
                )?;
                let iq = analyze_iq_u8(iq_frame, 512);
                (spectrum_averager.process(&raw), iq)
            };
            let (spectrum, iq_analysis) = spectrum;

            total_processing_time += processing_start.elapsed();
            processed_frames += 1;

            // The frame borrow has ended, so the accumulator can advance.
            iq_buffer.consume_frame(frame_bytes);

            let channel_bandwidth_hz = match demodulation_mode {
                DemodulationMode::Wfm => 180_000.0,
                DemodulationMode::Nfm => nfm_bandwidth.channel_bandwidth_hz() as f64,
                DemodulationMode::Am => am_bandwidth.hz() as f64,
                DemodulationMode::SsbUsb | DemodulationMode::SsbLsb => 6_000.0,
                DemodulationMode::Cw => 1_000.0,
            };
            let channel_level = estimate_channel_level_dbfs(
                &spectrum,
                current_center_frequency_hz as f64,
                channel_bandwidth_hz,
            );
            channel_level_dbfs_x10.store((channel_level * 10.0).round() as i32, Ordering::Relaxed);

            let mut scanner_finished = false;
            if let Some(scanner) = &mut frequency_scanner {
                for peak in scanner.observe(&spectrum) {
                    let _ = tx.try_send(StreamMessage::ScanSignal(peak));
                }
                let frame_duration = Duration::from_secs_f64(
                    active_fft_size as f64 / config.sample_rate.0.max(1) as f64,
                );
                if let Some(next) = scanner.advance(frame_duration) {
                    let _ = tx.try_send(StreamMessage::Spectrum(spectrum, iq_analysis));
                    input.tune(next)?;
                    current_center_frequency_hz = next;
                    iq_buffer = IqBuffer::new(frame_bytes);
                    spectrum_averager.reset();
                    let _ = tx.send(StreamMessage::Tuned(next));
                    continue;
                } else if !scanner.is_active() {
                    scanner_finished = true;
                }
            }
            if scanner_finished {
                frequency_scanner = None;
                let _ = tx.send(StreamMessage::ScanStopped);
            }
            match tx.try_send(StreamMessage::Spectrum(spectrum, iq_analysis)) {
                Ok(()) => {}

                Err(TrySendError::Full(_)) => {
                    // The GUI is behind. Drop this stale spectrum frame.
                }

                Err(TrySendError::Disconnected(_)) => {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }

            if processed_frames >= 100 {
                let average_ms =
                    total_processing_time.as_secs_f64() * 1000.0 / processed_frames as f64;

                let elapsed_seconds = measurement_start.elapsed().as_secs_f64();

                let processing_rate = if elapsed_seconds > 0.0 {
                    processed_frames as f64 / elapsed_seconds
                } else {
                    0.0
                };

                println!(
                    "[DSP] Average processing: {:.3} ms | Rate: {:.1} FFT frames/s",
                    average_ms, processing_rate
                );

                processed_frames = 0;
                total_processing_time = Duration::ZERO;
                measurement_start = Instant::now();
            }
        }
    }

    // Stop audio production and the hardware stream before returning.
    audio_enabled.store(false, Ordering::Relaxed);
    if let Some(writer) = recording_writer.take() {
        match writer.finish() {
            Ok((_file, summary)) => println!(
                "[RECORDING] Finalized {} IQ pairs ({} bytes)",
                summary.iq_pairs_written, summary.bytes_written
            ),
            Err(error) => {
                let _ = tx.send(StreamMessage::Error(format!(
                    "Could not finalize recording: {error}"
                )));
            }
        }
        let _ = tx.send(StreamMessage::Recording(false));
    }
    input.stop();

    println!("[IQ] Input stream stopped");

    Ok(())
}

// -------------------------------------------------------------
// FM AUTOMATIC FREQUENCY CONTROL (AFC)
// -------------------------------------------------------------

/// Estimate mean instantaneous frequency offset from unsigned 8-bit IQ samples.
/// The per-chunk I/Q mean is removed first to reduce tuner DC-offset influence.
/// Returns None for too-short or near-zero-energy chunks.
fn estimate_iq_frequency_offset_hz(iq: &[u8], sample_rate_hz: u32) -> Option<f32> {
    let pairs = iq.len() / 2;
    if pairs < 16 || sample_rate_hz == 0 {
        return None;
    }

    let mut mean_i = 0.0_f64;
    let mut mean_q = 0.0_f64;
    for pair in iq[..pairs * 2].chunks_exact(2) {
        mean_i += pair[0] as f64;
        mean_q += pair[1] as f64;
    }
    mean_i /= pairs as f64;
    mean_q /= pairs as f64;

    let mut previous: Option<(f64, f64)> = None;
    let mut phase_sum = 0.0_f64;
    let mut power_sum = 0.0_f64;
    let mut count = 0_usize;

    for pair in iq[..pairs * 2].chunks_exact(2) {
        let i = pair[0] as f64 - mean_i;
        let q = pair[1] as f64 - mean_q;
        power_sum += i * i + q * q;

        if let Some((prev_i, prev_q)) = previous {
            let cross = prev_i * q - prev_q * i;
            let dot = prev_i * i + prev_q * q;
            phase_sum += cross.atan2(dot);
            count += 1;
        }
        previous = Some((i, q));
    }

    if count == 0 || power_sum / (pairs as f64) < 4.0 {
        return None;
    }

    let mean_phase_step = phase_sum / count as f64;
    let offset_hz = mean_phase_step * sample_rate_hz as f64 / (2.0 * std::f64::consts::PI);
    if !offset_hz.is_finite() {
        return None;
    }
    Some(offset_hz as f32)
}

#[cfg(test)]
mod afc_tests {
    use super::estimate_iq_frequency_offset_hz;

    fn make_tone(offset_hz: f64, sample_rate_hz: f64, count: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(count * 2);
        for n in 0..count {
            let phase = 2.0 * std::f64::consts::PI * offset_hz * n as f64 / sample_rate_hz;
            let i = (127.5 + 65.0 * phase.cos()).round().clamp(0.0, 255.0) as u8;
            let q = (127.5 + 65.0 * phase.sin()).round().clamp(0.0, 255.0) as u8;
            bytes.push(i);
            bytes.push(q);
        }
        bytes
    }

    #[test]
    fn estimates_positive_frequency_offset() {
        let iq = make_tone(2_000.0, 2_400_000.0, 24_000);
        let estimate = estimate_iq_frequency_offset_hz(&iq, 2_400_000).unwrap();
        assert!((estimate - 2_000.0).abs() < 15.0, "estimate={estimate}");
    }

    #[test]
    fn estimates_negative_frequency_offset() {
        let iq = make_tone(-3_500.0, 2_400_000.0, 24_000);
        let estimate = estimate_iq_frequency_offset_hz(&iq, 2_400_000).unwrap();
        assert!((estimate + 3_500.0).abs() < 15.0, "estimate={estimate}");
    }

    #[test]
    fn rejects_short_or_invalid_input() {
        assert!(estimate_iq_frequency_offset_hz(&[127; 20], 2_400_000).is_none());
        assert!(estimate_iq_frequency_offset_hz(&[127; 100], 0).is_none());
    }
}

// -------------------------------------------------------------
// RF CHANNEL POWER METER AND RF SQUELCH
// -------------------------------------------------------------

/// Estimate integrated power in a frequency window around the tuned channel.
/// Spectrum values are dBFS per FFT bin; this returns a relative channel-power
/// estimate and is not a calibrated receiver RSSI measurement.
fn estimate_channel_level_dbfs(
    spectrum: &Spectrum,
    center_frequency_hz: f64,
    channel_bandwidth_hz: f64,
) -> f32 {
    if spectrum.len() == 0
        || !spectrum.bin_width_hz.is_finite()
        || spectrum.bin_width_hz <= 0.0
        || !channel_bandwidth_hz.is_finite()
        || channel_bandwidth_hz <= 0.0
    {
        return -120.0;
    }

    let Some(first_frequency_hz) = spectrum.frequency_at(0) else {
        return -120.0;
    };

    let center_index =
        ((center_frequency_hz - first_frequency_hz) / spectrum.bin_width_hz).round() as isize;
    let half_width_bins = (channel_bandwidth_hz / (2.0 * spectrum.bin_width_hz))
        .ceil()
        .max(1.0) as isize;
    let start = (center_index - half_width_bins).clamp(0, spectrum.len() as isize) as usize;
    let end = (center_index + half_width_bins + 1).clamp(0, spectrum.len() as isize) as usize;

    if start >= end {
        return -120.0;
    }

    let mut power_sum = 0.0_f64;
    let mut count = 0_usize;
    for level_dbfs in &spectrum.magnitudes_dbfs[start..end] {
        if level_dbfs.is_finite() {
            power_sum += 10.0_f64.powf(*level_dbfs as f64 / 10.0);
            count += 1;
        }
    }

    if count == 0 || power_sum <= 0.0 {
        return -120.0;
    }

    (10.0 * (power_sum / count as f64).log10()) as f32
}

/// Gate demodulated audio using the measured RF channel level.
/// 3 dB hysteresis and a short ramp avoid chatter and abrupt clicks.
fn apply_rf_squelch(
    samples: &mut [f32],
    measured_level_dbfs: f32,
    threshold_dbfs: f32,
    gate_gain: &mut f32,
    gate_open: &mut bool,
) {
    if samples.is_empty() {
        return;
    }

    if *gate_open {
        if measured_level_dbfs < threshold_dbfs - 3.0 {
            *gate_open = false;
        }
    } else if measured_level_dbfs >= threshold_dbfs {
        *gate_open = true;
    }

    let target = if *gate_open { 1.0_f32 } else { 0.0_f32 };
    const AUDIO_RATE_HZ: f32 = 48_000.0;
    let time_constant = if target > *gate_gain {
        0.012_f32
    } else {
        0.100_f32
    };
    let alpha = (-1.0 / (AUDIO_RATE_HZ * time_constant)).exp();

    for sample in samples {
        *gate_gain = alpha * *gate_gain + (1.0 - alpha) * target;
        *sample *= *gate_gain;
    }
}

#[cfg(test)]
mod rf_squelch_tests {
    use super::apply_rf_squelch;

    #[test]
    fn opens_and_closes_with_three_db_hysteresis() {
        let mut gain = 0.0;
        let mut open = false;
        let mut samples = vec![0.2; 4800];
        apply_rf_squelch(&mut samples, -55.0, -60.0, &mut gain, &mut open);
        assert!(open);
        assert!(gain > 0.9);

        let mut below_threshold_but_inside_hysteresis = vec![0.2; 480];
        apply_rf_squelch(
            &mut below_threshold_but_inside_hysteresis,
            -62.0,
            -60.0,
            &mut gain,
            &mut open,
        );
        assert!(open);

        // Allow 300 ms for the 100 ms release time constant.
        let mut quiet = vec![0.2; 14_400];

        apply_rf_squelch(&mut quiet, -64.0, -60.0, &mut gain, &mut open);

        assert!(!open);
        assert!(gain < 0.1);
    }
}

// -------------------------------------------------------------
// AUDIO SQUELCH / NOISE GATE
// -------------------------------------------------------------

/// Apply a smoothed audio-level gate to a block of demodulated audio.
/// This is deliberately an audio squelch, not an RF carrier/RSSI detector.
fn apply_audio_squelch(
    samples: &mut [f32],
    threshold_dbfs: f32,
    gate_gain: &mut f32,
    gate_open: &mut bool,
) {
    if samples.is_empty() {
        return;
    }

    let mean_square =
        samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    let rms = mean_square.sqrt();
    let level_dbfs = 20.0 * rms.max(1.0e-8).log10();

    // 3 dB hysteresis prevents rapid opening/closing near the threshold.
    if *gate_open {
        if level_dbfs < threshold_dbfs - 3.0 {
            *gate_open = false;
        }
    } else if level_dbfs >= threshold_dbfs {
        *gate_open = true;
    }

    let target = if *gate_open { 1.0_f32 } else { 0.0_f32 };
    const AUDIO_RATE_HZ: f32 = 48_000.0;
    let time_constant = if target > *gate_gain {
        0.008_f32
    } else {
        0.080_f32
    };
    let alpha = (-1.0 / (AUDIO_RATE_HZ * time_constant)).exp();

    for sample in samples {
        *gate_gain = alpha * *gate_gain + (1.0 - alpha) * target;
        *sample *= *gate_gain;
    }
}

#[cfg(test)]
mod audio_squelch_tests {
    use super::apply_audio_squelch;

    #[test]
    fn opens_above_threshold_and_closes_below_hysteresis() {
        let mut gain = 0.0;
        let mut open = false;
        let mut loud = vec![0.2; 4800];
        apply_audio_squelch(&mut loud, -30.0, &mut gain, &mut open);
        assert!(open);
        assert!(gain > 0.9);

        let mut quiet = vec![0.0001; 14_400];
        apply_audio_squelch(&mut quiet, -30.0, &mut gain, &mut open);
        assert!(!open);
        assert!(gain < 0.1);
    }

    #[test]
    fn leaves_gate_open_for_levels_inside_hysteresis_band() {
        let mut gain = 1.0;
        let mut open = true;
        let mut samples = vec![0.025; 240]; // approximately -32 dBFS
        apply_audio_squelch(&mut samples, -30.0, &mut gain, &mut open);
        assert!(open);
    }
}

// -------------------------------------------------------------
// EFRAME APPLICATION
// -------------------------------------------------------------

impl eframe::App for RustSdrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_device_scan();

        let ctx = ui.ctx().clone();
        self.poll_stream(&ctx);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.header(ui);

                let ctx = ui.ctx().clone();
                let available_width = ui.available_width();
                let splitter_width = 8.0;
                let left_width = self
                    .hardware_panel_width
                    .clamp(220.0, (available_width - 260.0 - splitter_width).max(220.0));
                let right_width = (available_width - left_width - splitter_width).max(220.0);
                let panel_height = ui.available_height().max(400.0);

                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_width, panel_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.device_panel(ui, &ctx),
                    );

                    let (split_rect, split_response) = ui.allocate_exact_size(
                        egui::vec2(splitter_width, panel_height.min(420.0)),
                        egui::Sense::drag(),
                    );
                    ui.painter().rect_filled(
                        split_rect.shrink2(egui::vec2(2.0, 5.0)),
                        3.0,
                        if split_response.hovered() || split_response.dragged() {
                            egui::Color32::from_rgb(80, 150, 220)
                        } else {
                            egui::Color32::from_gray(65)
                        },
                    );
                    if split_response.dragged() {
                        self.hardware_panel_width = (self.hardware_panel_width
                            + split_response.drag_delta().x)
                            .clamp(220.0, (available_width - 260.0).max(220.0));
                    }
                    split_response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                    ui.allocate_ui_with_layout(
                        egui::vec2(right_width, panel_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.receiver_controls(ui, &ctx),
                    );
                });

                ui.separator();
                self.spectrum_panel(ui);
                self.signal_analysis_panel(ui);
                self.plot_height_splitter(ui, true);
                self.waterfall_panel(ui);
                self.plot_height_splitter(ui, false);
            });
    }
}

// Request receiver shutdown when the app is closed.
impl Drop for RustSdrApp {
    fn drop(&mut self) {
        self.audio_enabled.store(false, Ordering::Relaxed);
        self.audio_stream = None;

        if let Some(stop_flag) = &self.stop_flag {
            stop_flag.store(true, Ordering::Relaxed);
        }
    }
}

fn bookmark_file_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(v) = std::env::var("APPDATA") {
            return PathBuf::from(v).join("RustSDR").join("bookmarks.json");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(v) = std::env::var("HOME") {
            return PathBuf::from(v)
                .join(".config")
                .join("rustsdr")
                .join("bookmarks.json");
        }
    }
    PathBuf::from("rustsdr_bookmarks.json")
}

// -------------------------------------------------------------
// MAIN
// -------------------------------------------------------------

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustSDR")
            .with_inner_size([1100.0, 750.0])
            .with_min_inner_size([800.0, 550.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RustSDR",
        options,
        Box::new(|cc| Ok(Box::new(RustSdrApp::new(cc)))),
    )
}
