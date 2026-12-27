// Release builds are windowed programs, so no console opens beside them.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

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
    if std::env::args().any(|argument| argument == "--validate-runtime") {
        if let Err(error) = validate_bundled_runtime() {
            eprintln!("Bundled runtime validation failed: {error:#}");
            std::process::exit(3);
        }
        return Ok(());
    }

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
            .with_title("PDF to Word")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/app.png")).unwrap_or_default())
            .with_inner_size([1260.0, 780.0])
            .with_min_inner_size([820.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "PDF Converter",
        options,
        Box::new(|cc| {
            gui::theme::install_fonts(&cc.egui_ctx);
            gui::theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::PdfConverterApp::new()))
        }),
    )
}

fn validate_bundled_runtime() -> anyhow::Result<()> {
    let executable = std::env::current_exe()?;
    let directory = executable.parent()
        .ok_or_else(|| anyhow::anyhow!("Application executable has no parent directory"))?;
    let pdfium_path = directory.join("pdfium.dll");
    let tesseract_path = directory.join("tesseract").join("tesseract.exe");

    let _pdfium = engine::pdf_renderer::PdfiumRenderer::from_library_path(&pdfium_path)?;
    let tesseract = engine::ocr::TesseractEngine::from_executable(&tesseract_path)?;
    let missing = tesseract.missing_languages(&vec!["eng".to_string()]);
    if !missing.is_empty() {
        anyhow::bail!("Bundled Tesseract is missing the English model: {}", missing.join(", "));
    }

    println!("Bundled PDFium and Tesseract runtimes loaded successfully.");
    Ok(())
}
