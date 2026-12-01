fn main() {
    use eframe::egui;

    fn main() -> eframe::Result {
        // Configure native window options (e.g., initial window size)
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([400.0, 300.0]),
            ..Default::default()
        };

        // Launch the native window and start the event loop
        eframe::run_native(
            "My egui App",
            options,
            Box::new(|_cc| Ok(Box::<MyApp>::default())),
        )
    }

    // Application state
    struct MyApp {
        name: String,
        age: u32,
    }

    impl Default for MyApp {
        fn default() -> Self {
            Self {
                name: "Rustacean".to_owned(),
                age: 28,
            }
        }
    }

    // UI layout and interaction logic
    impl eframe::App for MyApp {
        fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("Hello egui!");

                ui.horizontal(|ui| {
                    ui.label("Your name: ");
                    ui.text_edit_singleline(&mut self.name);
                });

                ui.add(egui::Slider::new(&mut self.age, 0..=120).text("Age"));

                if ui.button("Increment Age").clicked() {
                    self.age += 1;
                }

                ui.label(format!("Hello '{}', age {}", self.name, self.age));
            });
        }
    }
}
