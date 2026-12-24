//! Verbose logging must neither stall the worker nor corrupt its JSON output.
use std::{fs, io::Write, process::{Command, Stdio}, thread, time::{Duration, Instant}};

/// One page whose font has an unreadable ToUnicode map, which makes the PDF
/// library log a warning, as some real client files do.
fn minimal_pdf() -> Vec<u8> {
    let content = "BT /F1 12 Tf 20 100 Td <0001> Tj ET";
    let stream = |body: &str| format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        stream(content),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Broken /Encoding /Identity-H /ToUnicode 6 0 R >>".to_string(),
        stream("not a character map"),
    ];
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        write!(pdf, "{} 0 obj\n{body}\nendobj\n", index + 1).unwrap();
    }
    let xref = pdf.len();
    write!(pdf, "xref\n0 7\n0000000000 65535 f \n").unwrap();
    for offset in offsets {
        write!(pdf, "{offset:010} 00000 n \n").unwrap();
    }
    write!(pdf, "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").unwrap();
    pdf
}

#[test]
fn verbose_logging_does_not_stall_or_pollute_the_worker() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("page.pdf");
    fs::write(&input, minimal_pdf()).unwrap();
    let request = serde_json::json!({
        "job_id": "logging-test", "mode": "Standalone", "methods": ["WordConversion"],
        "items": [{"path": input, "display_name": "page.pdf", "sha256": null,
                   "source_kind": "PDF", "archive_path": null}],
        "settings": {"output_directory": root.path().join("out")},
    });
    let stdout_path = root.path().join("stdout.txt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_PdfConverter"))
        .arg("--worker")
        .env("RUST_LOG", "trace")
        .env("LOCALAPPDATA", root.path())
        .env("APPDATA", root.path())
        .stdin(Stdio::piped())
        .stdout(fs::File::create(&stdout_path).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(child.stdin.as_mut().unwrap(), "{request}").unwrap();

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!("worker stalled while logging");
        }
        thread::sleep(Duration::from_millis(100));
    };
    assert!(status.success());
    let output = fs::read_to_string(stdout_path).unwrap();
    assert!(output.contains("Finished"));
    for line in output.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("stdout must be JSON lines");
    }
}
