"""Render the Vita HUD and verify its PNG capture on a host with Cargo installed.

Use --offline for an existing crate cache, --preview PATH to keep a PNG.
"""
from pathlib import Path
import argparse
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = """
[package]
name="hud-check"
version="0.1.0"
edition="2024"
[dependencies]
egui="=0.31.1"
ab_glyph="0.2"
image={version="0.25",default-features=false,features=["png"]}
"""
MAIN = r'''
#![allow(dead_code)]
mod pipeline {
    #[path="@ROOT@/src/pipeline/dashboard.rs"] pub(crate) mod dashboard;
    pub mod recording {
        pub fn picture_file()->std::io::Result<std::fs::File>{std::fs::File::create("photo.png")}
    }
}
#[path="@ROOT@/src/streaming/video/hud_overlay.rs"] mod hud_overlay;
#[path="@ROOT@/src/streaming/video/bar.rs"] mod bar;
#[path="@ROOT@/src/streaming/video/shot.rs"] mod shot;
fn main(){
    let mut cache=hud_overlay::GlyphCache::default();
    let mut rows=Vec::new();
    let bg=0xff302518u32;
    for label in ["","REC","PAUSE","REC ! <64 MiB","REC ...","SAVE ...","hidden"]{
        let bar=bar::Bar::new("enc:1280x720 shown:59.9 txK:103 rxK:5208 bw:4795 rxGap:21 qFull:0",true,label,0,label=="hidden");
        let pixels=bar.paint(&mut cache);
        let mut overlay=hud_overlay::OverlayImage::default();
        overlay.append_bar(&pixels);
        let mut fb=vec![bg;1024*544];
        unsafe{overlay.blit(fb.as_mut_ptr() as usize,4096,960,544);}
        for (i,&px) in pixels.iter().enumerate() {
            assert_eq!(fb[i/960*1024+i%960],if px==0 {bg}else{px});
        }
        assert!(fb[40*1024..].iter().all(|&p|p==bg));
        if label=="hidden" {assert!(overlay.pixel_count()<1600);}
        if label=="REC" {
            let sh=shot::Shot::default();
            sh.request(bar.clone());
            let mut buffer=vec![bg;1024*544];
            // Non-image data in the pitch padding must not enter the screenshot.
            for row in buffer.chunks_exact_mut(1024){row[960..].fill(0xff0000ff);}
            unsafe{sh.capture(buffer.as_ptr() as usize,4096,960,544);}
            drop(sh);
            let result=image::open("photo.png").unwrap().to_rgba8();
            assert_eq!(result.dimensions(),(960,544));
            for (i,px) in result.pixels().enumerate(){
                assert_eq!(px.0,fb[i/960*1024+i%960].to_le_bytes());
            }
        }
        for row in fb.chunks_exact(1024).take(40){
            rows.extend(row[..960].iter().flat_map(|p|p.to_le_bytes()));
        }
    }
    image::save_buffer("bar.png",&rows,960,280,image::ExtendedColorType::Rgba8).unwrap();
    println!("PASS seven HUD states, padded framebuffer, 960 x 544 PNG pixel equality");
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--preview", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp)
        (path / "src").mkdir()
        (path / "Cargo.toml").write_text(MANIFEST)
        (path / "src/main.rs").write_text(MAIN.replace("@ROOT@", ROOT.as_posix()))
        for command in ("test", "run"):
            flags = ["--offline"] if args.offline else []
            subprocess.run(["cargo", command, "-q", *flags], cwd=path, check=True)
        if args.preview:
            shutil.copyfile(path / "bar.png", args.preview)


if __name__ == "__main__":
    main()
