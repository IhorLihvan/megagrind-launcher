use anyhow::{bail, Result};
use std::path::{Component, Path, PathBuf};

/// Перевіряє шлях з маніфесту: лише відносний, без `..`, дисків, кореня та `\`-обходу.
/// Повертає нормалізований шлях (з `/` як роздільником).
pub fn validate_manifest_path(p: &str) -> Result<PathBuf> {
    if p.is_empty() || p.contains('\0') {
        bail!("порожній шлях або NUL: {p:?}");
    }
    // Однаково трактуємо обидва роздільники, щоб `..\x` не проскочив на Windows.
    let unified = p.replace('\\', "/");
    if unified.starts_with('/') || unified.chars().nth(1) == Some(':') {
        bail!("абсолютний шлях заборонений: {p:?}");
    }
    let mut out = PathBuf::new();
    for part in unified.split('/') {
        match part {
            "" | "." => continue,
            ".." => bail!("'..' у шляху заборонено: {p:?}"),
            s => out.push(s),
        }
    }
    // Остаточна перевірка на випадок екзотичних префіксів Windows.
    if Path::new(&out).components().any(|c| !matches!(c, Component::Normal(_))) || out.as_os_str().is_empty() {
        bail!("некоректний шлях: {p:?}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal() {
        assert_eq!(validate_manifest_path("mods/a.jar").unwrap(), PathBuf::from("mods").join("a.jar"));
        assert!(validate_manifest_path("./config/x.toml").is_ok());
    }

    #[test]
    fn rejects_bad() {
        for bad in ["", "../x", "mods/../../x", "/etc/passwd", "C:/x", "C:\\x", "..\\x", "\\\\srv\\share", "a/./.."] {
            assert!(validate_manifest_path(bad).is_err(), "{bad}");
        }
    }
}
