//! The package, never a settings file, chooses the identity. Standalone rustc
//! harnesses run inside a disposable directory with the historical Lab paths.
#![allow(dead_code, unused_imports)]
pub const LAB: bool = matches!(option_env!("XHOME_LAB"), Some(v) if matches!(v.as_bytes(), b"1"));
pub const NAME: &str = if LAB { "greenvita-51" } else { "GreenVita" };
pub const DIAGNOSTICS: bool = LAB || cfg!(test);
macro_rules! data_path {
    ($suffix:literal) => {
        if cfg!(test) || matches!(option_env!("XHOME_LAB"), Some(v) if matches!(v.as_bytes(), b"1")) {
            concat!("ux0:data/greenvita-lab", $suffix)
        } else {
            concat!("ux0:data/xcloud-rust", $suffix)
        }
    };
}
pub(crate) use data_path;
