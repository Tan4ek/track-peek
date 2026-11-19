use std::{error::Error, fs, path::Path, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    let destination = std::env::args()
        .nth(1)
        .ok_or("Provide a destination file.")?;
    let output = Command::new("cargo")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            "aarch64-apple-darwin",
        ])
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or("Missing dependency graph.")?;
    let mut notices = String::from(
        "Track Peek — third-party notices\n\nSource: https://github.com/Tan4ek/track-peek\n\n",
    );
    for package in metadata["packages"].as_array().ok_or("Missing packages.")? {
        if package["source"].is_null() || !nodes.iter().any(|n| n["id"] == package["id"]) {
            continue;
        }
        let root = Path::new(
            package["manifest_path"]
                .as_str()
                .ok_or("Missing manifest.")?,
        )
        .parent()
        .ok_or("Missing package directory.")?;
        let mut files = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if entry.file_type()?.is_file()
                && ["license", "licence", "copying", "copyright", "notice"]
                    .iter()
                    .any(|p| name.starts_with(p))
            {
                files.push(entry.path());
            }
        }
        files.sort();
        notices.push_str(&format!(
            "{} {} — {}\n",
            package["name"].as_str().unwrap_or_default(),
            package["version"].as_str().unwrap_or_default(),
            package["license"].as_str().unwrap_or("See license text")
        ));
        if files.is_empty() {
            let repository = package["repository"].as_str();
            let allows_mit = package["license"].as_str().is_some_and(|license| {
                license == "MIT"
                    || license
                        .split(" OR ")
                        .any(|option| option.trim_matches(['(', ')']) == "MIT")
            });
            let fallback = include_str!("license-fallbacks.txt")
                .trim_start_matches("@@ ")
                .split("\n@@ ")
                .filter_map(|entry| entry.split_once('\n'))
                .find(|(source, _)| allows_mit && Some(*source) == repository)
                .map(|(_, text)| text)
                .ok_or_else(|| format!("No license text found for {}", package["name"]))?;
            notices.push_str(fallback);
            notices.push_str("\n\n");
        }
        for file in files {
            notices.push_str(&fs::read_to_string(file)?);
            notices.push_str("\n\n");
        }
    }
    fs::write(destination, notices)?;
    Ok(())
}
