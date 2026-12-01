use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
};
use std::time::Duration;

use eframe::egui;
use num_complex::Complex32;

use rs_rtl::{DeviceId, RtlSdr};
use rustsdr_core::{ReceiverConfig, ReceiverState, SdrDeviceInfo};
use rustsdr_dsp::{Spectrum, compute_spectrum};
use rustsdr_hardware::discover_rtl_devices;

// One FFT frame contains 65,536 complex IQ samples.
// Each complex sample contains two unsigned bytes: I and Q.
const FFT_SIZE: usize = 65_536;
const IQ_FRAME_BYTES: usize = FFT_SIZE * 2;

const MIN_DBFS: f32 = -100.0;
const MAX_DBFS: f32 = 0.0;

enum StreamMessage {
    Spectrum(Spectrum),
    Error(String),
    Stopped,
}

struct RustSdrApp {
    config: ReceiverConfig,
    state: ReceiverState,

    devices: Vec<SdrDeviceInfo>,
    selected_device: Option<String>,

    scanning: bool,
    scan_receiver: Option<Receiver<Result<Vec<SdrDeviceInfo>, String>>>,

    // Live spectrum state
    spectrum: Option<Spectrum>,
    stream_receiver: Option<Receiver<StreamMessage>>,
    stop_flag: Option<Arc<AtomicBool>>,

    error: Option<String>,
}

impl RustSdrApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());

        Self {
            config: ReceiverConfig::default(),
            state: ReceiverState::Disconnected,

            devices: Vec::new(),
            selected_device: None,

            scanning: false,
            scan_receiver: None,

            spectrum: None,
            stream_receiver: None,
            stop_flag: None,

            error: None,
        }
    }

    // ---------------------------------------------------------
    // DEVICE DISCOVERY
    // ---------------------------------------------------------

    fn scan_devices(&mut self, ctx: egui::Context) {
        if self.scanning {
            return;
        }

        let (tx, rx) = mpsc::channel();

        self.scanning = true;
        self.error = None;
        self.scan_receiver = Some(rx);

        std::thread::spawn(move || {
            let result = discover_rtl_devices();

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

        let Some(selected_id) = self.selected_device.as_ref() else {
            self.error = Some("Select an RTL-SDR device first.".to_string());
            return;
        };

        let Some(device_index) = self
            .devices
            .iter()
            .find(|device| &device.id == selected_id)
            .map(|device| device.index)
        else {
            self.error = Some("Selected device is no longer available.".to_string());
            return;
        };

        let config = self.config;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);

        // Bounded channel prevents old spectrum frames accumulating.
        let (tx, rx) = mpsc::sync_channel::<StreamMessage>(2);

        self.error = None;
        self.spectrum = None;
        self.state = ReceiverState::Running;

        self.stop_flag = Some(stop_flag);
        self.stream_receiver = Some(rx);

        std::thread::spawn(move || {
            let result = run_receiver(device_index, config, worker_stop, &tx);

            if let Err(error) = result {
                let _ = tx.send(StreamMessage::Error(error));
            }

            let _ = tx.send(StreamMessage::Stopped);

            ctx.request_repaint();
        });
    }

    fn stop_receiver(&mut self) {
        if let Some(stop_flag) = &self.stop_flag {
            stop_flag.store(true, Ordering::Relaxed);
        }
    }

    fn poll_stream(&mut self, ctx: &egui::Context) {
        let messages: Vec<StreamMessage> = self
            .stream_receiver
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();

        for message in messages {
            match message {
                StreamMessage::Spectrum(spectrum) => {
                    self.spectrum = Some(spectrum);
                }

                StreamMessage::Error(error) => {
                    self.error = Some(error);
                }

                StreamMessage::Stopped => {
                    self.state = if self.error.is_some() {
                        ReceiverState::Error
                    } else {
                        ReceiverState::Idle
                    };

                    self.stop_flag = None;
                    self.stream_receiver = None;
                }
            }
        }

        if self.state == ReceiverState::Running {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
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
                device.name, device.vendor_id, device.product_id,
            );

            if self.state == ReceiverState::Running {
                ui.selectable_label(selected, title);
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
    // RECEIVER CONFIGURATION
    // ---------------------------------------------------------

    fn receiver_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading("Receiver Configuration");

        ui.add_enabled_ui(self.state != ReceiverState::Running, |ui| {
            ui.horizontal(|ui| {
                ui.label("Center frequency:");

                let mut mhz = self.config.center_frequency.0 as f64 / 1_000_000.0;

                if ui
                    .add(egui::DragValue::new(&mut mhz).speed(0.001).suffix(" MHz"))
                    .changed()
                {
                    self.config.center_frequency.0 = (mhz * 1_000_000.0) as u64;
                }
            });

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

        ui.separator();

        ui.horizontal(|ui| {
            if self.state == ReceiverState::Running {
                if ui.button("■ Stop Receiver").clicked() {
                    self.stop_receiver();
                }
            } else if ui
                .add_enabled(
                    self.selected_device.is_some(),
                    egui::Button::new("▶ Start Receiver"),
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
    }

    // ---------------------------------------------------------
    // SPECTRUM DISPLAY
    // ---------------------------------------------------------

    fn spectrum_panel(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Spectrum Analyzer");

            if let Some(spectrum) = &self.spectrum {
                ui.separator();

                ui.label(format!("FFT: {}", spectrum.len()));

                ui.label(format!("Resolution: {:.2} Hz", spectrum.bin_width_hz));
            }
        });

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), 320.0),
            egui::Sense::hover(),
        );

        let rect = response.rect;

        painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(12, 19, 29));

        // Reserve room for frequency and dBFS labels.
        let plot = egui::Rect::from_min_max(
            rect.min + egui::vec2(48.0, 12.0),
            rect.max - egui::vec2(12.0, 28.0),
        );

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

            let db = MAX_DBFS - fraction * (MAX_DBFS - MIN_DBFS);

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
                let points: Vec<egui::Pos2> = spectrum
                    .magnitudes_dbfs
                    .iter()
                    .enumerate()
                    .map(|(index, db)| {
                        let x = plot.left() + index as f32 / (count - 1) as f32 * plot.width();

                        let normalized = ((*db - MIN_DBFS) / (MAX_DBFS - MIN_DBFS)).clamp(0.0, 1.0);

                        let y = plot.bottom() - normalized * plot.height();

                        egui::pos2(x, y)
                    })
                    .collect();

                painter.add(egui::Shape::line(
                    points,
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(50, 220, 150)),
                ));

                // Peak marker.
                if let Some((peak_index, peak_frequency, peak_dbfs)) = spectrum.peak() {
                    let peak_x =
                        plot.left() + peak_index as f32 / (count - 1) as f32 * plot.width();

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

                // Frequency labels.
                let start = spectrum.frequency_at(0).unwrap();
                let center = spectrum.center_frequency_hz;
                let end = spectrum.frequency_at(count - 1).unwrap();

                let labels = [
                    (plot.left(), start),
                    (plot.center().x, center),
                    (plot.right(), end),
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

        ui.label("Y axis: dBFS | X axis: Frequency");
    }

    // ---------------------------------------------------------
    // WATERFALL PLACEHOLDER
    // ---------------------------------------------------------

    fn waterfall_panel(&self, ui: &mut egui::Ui) {
        ui.heading("Waterfall");

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), 120.0),
            egui::Sense::hover(),
        );

        painter.rect_filled(response.rect, 4.0, egui::Color32::from_rgb(12, 19, 29));

        painter.text(
            response.rect.center(),
            egui::Align2::CENTER_CENTER,
            "Waterfall visualization — next milestone",
            egui::FontId::proportional(14.0),
            egui::Color32::GRAY,
        );
    }
}

// -------------------------------------------------------------
// BACKGROUND RECEIVER WORKER
// -------------------------------------------------------------

fn run_receiver(
    device_index: usize,
    config: ReceiverConfig,
    stop: Arc<AtomicBool>,
    tx: &SyncSender<StreamMessage>,
) -> Result<(), String> {
    // Open selected hardware.
    let mut sdr = RtlSdr::open(DeviceId::Index(device_index))
        .map_err(|e| format!("Failed to open RTL-SDR: {e}"))?;

    // Configure receiver.
    let frequency = u32::try_from(config.center_frequency.0)
        .map_err(|_| "Frequency is outside the supported range".to_string())?;

    sdr.set_sample_rate(config.sample_rate.0)
        .map_err(|e| format!("Sample rate configuration failed: {e}"))?;

    sdr.set_center_freq(frequency)
        .map_err(|e| format!("Frequency configuration failed: {e}"))?;

    sdr.set_bandwidth(0)
        .map_err(|e| format!("Bandwidth configuration failed: {e}"))?;

    match config.gain_db {
        Some(gain) => {
            sdr.set_gain_manual((gain * 10.0).round() as i32)
                .map_err(|e| format!("Gain configuration failed: {e}"))?;
        }
        None => {
            sdr.set_gain_auto()
                .map_err(|e| format!("Automatic gain configuration failed: {e}"))?;
        }
    }

    let actual_frequency = sdr.center_freq() as f64;
    let actual_sample_rate = sdr.sample_rate() as f64;

    // Start USB IQ streaming.
    let reader = sdr
        .start_streaming()
        .map_err(|e| format!("Failed to start IQ streaming: {e}"))?;

    let mut pending = Vec::<u8>::with_capacity(IQ_FRAME_BYTES * 2);

    while !stop.load(Ordering::Relaxed) {
        let chunk: Option<Vec<u8>> = reader
            .recv()
            .map_err(|e| format!("IQ streaming error: {e}"))?;

        let Some(chunk) = chunk else {
            break;
        };

        pending.extend_from_slice(&chunk);

        // Process complete FFT frames.
        while pending.len() >= IQ_FRAME_BYTES {
            if stop.load(Ordering::Relaxed) {
                break;
            }

            let complex_samples: Vec<Complex32> = pending[..IQ_FRAME_BYTES]
                .chunks_exact(2)
                .map(|pair| {
                    let i = (pair[0] as f32 - 127.5) / 127.5;
                    let q = (pair[1] as f32 - 127.5) / 127.5;

                    Complex32::new(i, q)
                })
                .collect();

            // Remove consumed IQ bytes, retaining any partial next frame.
            pending.drain(..IQ_FRAME_BYTES);

            let spectrum = compute_spectrum(&complex_samples, actual_frequency, actual_sample_rate)
                .map_err(|e| format!("FFT processing failed: {e}"))?;

            // Drop stale frames rather than blocking USB acquisition.
            match tx.try_send(StreamMessage::Spectrum(spectrum)) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => {
                    reader.stop();
                    return Ok(());
                }
            }
        }
    }

    reader.stop();
    drop(reader);

    Ok(())
}

// -------------------------------------------------------------
// EFRAME APPLICATION
// -------------------------------------------------------------

impl eframe::App for RustSdrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_device_scan();

        let ctx = ui.ctx().clone();
        self.poll_stream(&ctx);

        ui.vertical(|ui| {
            self.header(ui);

            ui.columns(2, |columns| {
                self.device_panel(&mut columns[0], &ctx);
                self.receiver_controls(&mut columns[1], &ctx);
            });

            ui.separator();

            self.spectrum_panel(ui);

            ui.separator();

            self.waterfall_panel(ui);
        });
    }
}

// Stop the worker when the application is closed.
impl Drop for RustSdrApp {
    fn drop(&mut self) {
        if let Some(stop_flag) = &self.stop_flag {
            stop_flag.store(true, Ordering::Relaxed);
        }
    }
}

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
