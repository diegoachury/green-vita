//! The package, never a settings file, chooses the identity. Standalone rustc
//! harnesses run inside a disposable directory with the historical Lab paths.
#![allow(dead_code, unused_imports)]
pub const LAB: bool = matches!(option_env!("XHOME_LAB"), Some(v) if matches!(v.as_bytes(), b"1"));
pub const NAME: &str = "greenvita-51";
pub const DIAGNOSTICS: bool = LAB || cfg!(test);
macro_rules! data_path {
    ($suffix:literal) => {
        concat!("ux0:data/greenvita-lab", $suffix)
    };
}
pub(crate) use data_path;
