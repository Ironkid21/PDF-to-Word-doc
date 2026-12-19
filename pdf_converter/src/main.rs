mod app;
mod core;
mod engine;
mod gui;
mod infrastructure;
mod intake;
mod lan;
mod storage;
mod worker;
mod conversion;

fn main() -> eframe::Result<()> {
    infrastructure::logging::init();
    if std::env::args().any(|argument| argument == "--worker") {
        if let Err(error) = worker::run_worker_process() {
            eprintln!("Worker process failed: {error:#}");
            std::process::exit(2);
        }
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("PDF Converter")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([820.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "PDF Converter",
        options,
        Box::new(|cc| {
            gui::theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::PdfConverterApp::new()))
        }),
    )
}
