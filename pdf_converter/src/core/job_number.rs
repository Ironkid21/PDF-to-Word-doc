//! Readable, sequential job numbers: 0001, 0002, ...

use std::{fs, path::Path};

/// Returns the next number and records it. Existing `Job_` folders are also
/// counted, so numbering continues if the counter file is lost.
pub fn next(counter_file: &Path, output_directory: &Path) -> std::io::Result<u64> {
    let saved = fs::read_to_string(counter_file).ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let on_disk = fs::read_dir(output_directory).into_iter().flatten().flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let digits = name.strip_prefix("Job_").unwrap_or(&name).split('-').next()?;
            // Old random identifiers have more than six characters here.
            (digits.len() <= 6).then(|| digits.parse::<u64>().ok()).flatten()
        })
        .max()
        .unwrap_or(0);
    let number = saved.max(on_disk) + 1;
    if let Some(parent) = counter_file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(counter_file, number.to_string())?;
    Ok(number)
}

/// LAN jobs carry the computer name, so two clients never share an identifier.
pub fn identifier(number: u64, computer_for_lan: Option<&str>) -> String {
    match computer_for_lan {
        Some(computer) => {
            let safe: String = computer.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(30).collect();
            format!("{number:04}-{}", if safe.is_empty() { "PC" } else { &safe })
        }
        None => format!("{number:04}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_increase_and_survive_a_lost_counter() {
        let root = tempfile::tempdir().unwrap();
        let counter = root.path().join("counter.txt");
        assert_eq!(next(&counter, root.path()).unwrap(), 1);
        assert_eq!(next(&counter, root.path()).unwrap(), 2);
        fs::remove_file(&counter).unwrap();
        fs::create_dir(root.path().join("Job_0007")).unwrap();
        fs::create_dir(root.path().join("Job_e324ae71-8306-4b56-8017-03cebbfc33cc")).unwrap();
        assert_eq!(next(&counter, root.path()).unwrap(), 8);
        assert_eq!(identifier(8, Some("OFFICE PC_1")), "0008-OFFICEPC1");
    }
}
