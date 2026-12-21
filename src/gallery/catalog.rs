//! Only media made by this installation. Never import paths from a request.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub video: bool,
    pub bytes: u64,
    pub stamp: u64,
}

impl Item {
    pub fn open(&self) -> io::Result<fs::File> {
        let m = fs::symlink_metadata(&self.path)?;
        if !m.is_file() || m.len() != self.bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let f = fs::File::open(&self.path)?;
        if f.metadata()?.len() != self.bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(f)
    }
    pub fn date(&self) -> String {
        if self.stamp == 0 {
            return "—".into();
        }
        let day = self.stamp / 86_400_000;
        // Civil date, March-based 400-year Gregorian cycles (UTC).
        let z = day + 719468;
        let era = z / 146097;
        let d = z % 146097;
        let y = (d - d / 1460 + d / 36524 - d / 146096) / 365;
        let doy = d - (365 * y + y / 4 - y / 100);
        let m = (5 * doy + 2) / 153;
        let dd = doy - (153 * m + 2) / 5 + 1;
        let mm = if m < 10 { m + 3 } else { m - 9 };
        let yyyy = y + era * 400 + u64::from(mm <= 2);
        format!("{dd:02}/{mm:02}/{yyyy}")
    }
}
pub fn scan(dir: &Path, base: &str) -> io::Result<Vec<Item>> {
    let mut v = vec![];
    if fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(v),
        Err(e) => return Err(e),
    };
    let prefix = format!("{base}-");
    for entry in rd.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.len() > 128
            || !name.starts_with(&prefix)
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
        {
            continue;
        }
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !matches!(ext, "mkv" | "png") {
            continue;
        }
        let Ok(m) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !m.is_file() {
            continue;
        }
        let stamp = stem[prefix.len()..]
            .split('-')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|t| *t > 0 && *t < 253402300800000)
            .or_else(|| {
                m.modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|x| x.as_millis() as u64)
            })
            .unwrap_or_default();
        v.push(Item {
            path: entry.path(),
            video: ext == "mkv",
            stamp,
            bytes: m.len(),
        });
    }
    v.sort_unstable_by(|a, b| (b.stamp, &b.path).cmp(&(a.stamp, &a.path)));
    Ok(v)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archive() {
        let d = std::env::temp_dir().join(format!(
            "gallery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(scan(&d, "GreenVita").unwrap().is_empty());
        fs::create_dir(&d).unwrap();
        for i in 0..500 {
            let ext = if i % 2 == 0 { "png" } else { "mkv" };
            fs::write(
                d.join(format!("GreenVita-{}-00.{ext}", 1709164800000u64 + i)),
                b"",
            )
            .unwrap();
            if i == 0 {
                assert_eq!(scan(&d, "GreenVita").unwrap().len(), 1)
            }
        }
        fs::write(d.join("greenvita-51-123-01.png"), b"x").unwrap();
        fs::write(d.join("GreenVita-123-01.png.part"), b"x").unwrap();
        fs::create_dir(d.join("GreenVita-123-00.png")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            d.join("greenvita-51-123-01.png"),
            d.join("GreenVita-link.png"),
        )
        .unwrap();
        let a = scan(&d, "GreenVita").unwrap();
        assert_eq!(a.len(), 500);
        assert!(a[0].video);
        assert_eq!(a[0].date(), "29/02/2024");
        assert_eq!(scan(&d, "greenvita-51").unwrap().len(), 1);
        fs::write(&a[1].path, b"x").unwrap();
        assert!(a[1].open().is_err());
        fs::remove_dir_all(d).unwrap();
    }
}
