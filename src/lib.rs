pub mod domains;
pub mod recipe;
pub mod search;
pub mod storage;

use std::{env, io, path::PathBuf};

pub fn app_dir(variable: &str, fallback: &str) -> io::Result<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(fallback)))
        .map(|p| p.join("mediadesk"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Missing home directory"))
}
