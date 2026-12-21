<p align="center">
  <img src="assets/greenvita.png" alt="GreenVita" width="220">
</p>

<h1 align="center">GreenVita</h1>

<p align="center">
  Xbox Cloud Gaming and Xbox Remote Play (home console streaming) on PlayStation Vita.
  <br>
  A native Rust client with an egui/SDL2 interface and hardware H.264 decoding.
</p>

<p align="center">
  <img alt="Rust 2024" src="https://img.shields.io/badge/Rust-2024-f74c00?style=for-the-badge&logo=rust&logoColor=white">
  <img alt="PS Vita homebrew" src="https://img.shields.io/badge/PS%20Vita-homebrew-44aa00?style=for-the-badge">
  <img alt="Xbox Cloud Gaming" src="https://img.shields.io/badge/Xbox-Cloud%20Gaming-107c10?style=for-the-badge&logo=xbox&logoColor=white">
</p>

This local build is an independent fork of [GreenVita](https://github.com/michalkrol/green-vita).
It uses the upstream title ID `GREENVITA`. **Installing it replaces the regular app.**
Back up `ux0:data/xcloud-rust` privately and keep your previous VPK before updating.
The session and its key can be stored together on the card. Treat both the card and
the backup as credentials. To roll back, close the app, reinstall the previous VPK
and restore the backup if needed. An expired session may require sign-in again.

Home streaming uses Balance, with congestion feedback (TWCC), safe keyframe recovery
and a ceiling of 5000 kbps. Lower manual limits still apply. Cloud streaming keeps
its selected limit. This build includes no VPN.

For a separate experimental installation use `make lab`. It creates
`target/lab/greenvita-51.vpk` with title ID `GVLAB0001` and its own
`ux0:data/greenvita-lab` folder. [Lab guide](docs/GREENVITA-LAB.md).

## Install

You need a homebrew-enabled PS Vita with VitaShell and a Microsoft account:
- **Home streaming:** your own Xbox on the same network, signed in with the
  same account, with Remote Play enabled (Settings → Devices & connections →
  Remote features).
- **Cloud:** a Game Pass subscription that includes Xbox Cloud Gaming, in a
  country where it is available.

1. Build `green-vita.vpk` with `make vpk` from this branch or use its verified test artifact.
2. Verify with `python3 tools/check-release.py path/to/green-vita.vpk`, then transfer the VPK to the Vita. Use `--lab` for a Lab package.
3. Install it with VitaShell.
4. Launch GreenVita and complete device-code sign-in if prompted.

> [!IMPORTANT]
> Enable **Unsafe Homebrew** in HENkaku Settings. GreenVita needs access to the
> Vita hardware video-decoder module.

## Gallery (0.5.49)

Select **Gallery** below Cloud and Home after signing in. It shows GreenVita PNG
screenshots and MKV recordings in this installation’s `recordings` directory.
Use the D-pad or touch. Up from the top row selects the filters. X opens an item
or toggles video playback, left and right change items, and Circle returns.
Pause holds the current picture and audio. Tap Resume or press X to continue.
Switching to LiveArea pauses the open video. Closing the player or leaving
the app completely ends playback. Use Down then X to share a video. Tap the picture to hide or restore controls.

For Wi-Fi sharing, use a trusted private network. Scan the QR code within two
minutes, tap Download on your phone, then approve once on the Vita. The link
gives access to one file. Return to cancel. Local HTTP is unencrypted.
The download is the original PNG or MKV. A phone may need a separate MKV player.
No Bluetooth file transfer or cloud upload is included.

Video preview is for this app’s H.264 and Opus recordings. It targets up to
30 image updates per second at 480 × 272. Preview omits the optional indicator
subtitles. Downloads keep the original resolution, frame rate and tracks.
See the [design and test plan](docs/features/galeria/plan.md).

## Optional network testing

[Wi-Fi Turbo for PS Vita](https://github.com/juanjsebgarcia/vita-turbo-wifi) is an
independent taiHEN plugin. Its effect on GreenVita has not been measured.
Keep the Wi-Fi configuration fixed when comparing builds. Local decoder
overflows can also cause freezes, even with minimal packet loss.

## Settings

All settings are saved in `ux0:data/xcloud-rust/settings.json`.

### Settings screen

| Section | Setting | What it does |
|---|---|---|
| Language | Language | UI language. |
| This game (cloud titles only) | Swap bumpers and triggers | LB/RB and LT/RT trade places for this game. |
| | Rear touch for L2/R2/L3/R3 | The rear touchpad's zones press L2/R2/L3/R3. Turn off if you grip the back. |
| | Front touch for L2/R2/L3/R3 | The front screen's zones press those buttons instead of acting as a touch pointer. |
| Controls | Swap bumpers and triggers (all games) | The same swap for every stream, home included. |
| | Capture PS button | Tap = Xbox guide. Hold until the on-screen bar turns blue (0.4 s), then let go = Vita home screen; keep holding = the Vita's Quick Menu. Off (default) = the PS button behaves as usual. |
| | Quick menu: SELECT + START / SELECT + PS | The button combo that opens the in-stream menu: hold SELECT, then press the second button (it is not sent to the game). SELECT on its own always goes to the game as View, held for as long as you hold it (scoreboards, action menus). SELECT + PS can be picked only while Capture PS button is on; with capture off, SELECT + START applies. The connecting screen shows the combo that applies and whether PS is captured. |
| Video | Bitrate cap | Applies on the next connection. Home uses the lower of 5000 kbps and your limit. None removes the limit for cloud only. |
| | Loss repair: Auto / Off | Auto briefly holds a damaged frame (up to ~45 ms) while lost packets are resent, only when resends arrive in time on your connection; Off shows the damage and waits for a keyframe. Live. |
| Indicators | Off / FPS, network and battery / Full | Live statistics. |
| Quick menu | Recording | Save game video, audio and an optional indicator subtitle track to MKV in `ux0:data/xcloud-rust/recordings`. Tap REC again to stop early. Each clip ends automatically after 30 seconds. The next recording starts a new file. The camera button saves a PNG. Wait for the Gallery confirmation before closing the app. |

### Advanced settings

Edit `settings.json` only while the application is closed. Back it up first.
Unreadable files are kept as `settings.invalid.json`. Lab-only keys are ignored.

| Key | Default | What it does |
|---|---|---|
| `home_console_ip` | `null` | LAN IPv4 of your console, e.g. `"192.168.0.123"`. Home streams connect to it directly instead of through your router. |
| `twcc_feedback` | `"Auto"` | Cloud uses Auto (enabled), On or Off. Home always enables feedback. |
| `direct_present` | `true` | Low-latency display (decodes straight into the screen buffer). The debug overlay is drawn into the frames on this path too. |
| `decoder_drain` | `1` | Restarts the hardware decoder before a keyframe when it holds extra pictures, so latency the decoder built up does not stay. `0` = off. |
| `low_delay_mode` | `2` | Decoder low-delay mode. `2` = the hardware decoder hands out each picture as soon as it is decoded instead of holding 5 back: about 72 ms less delay (measured). `-1` = off (the decoder's normal 5-picture hold). `4` is partial, `6` behaves like `2`. Needs `videodec_config` `2`. Next stream start. See [docs/DECODER-LOW-DELAY.md](docs/DECODER-LOW-DELAY.md). |
| `videodec_config` | `2` | Puts the decoder in the mode that accepts `low_delay_mode`; leave at `2`. `-1` = not called. Next stream start. |
| `burst_queue` | `0` | `1` = absorb bursts with a deeper decode queue instead of skipping ahead. |
| `validation_metrics` | `false` | Opt in to numeric session measurements. |

## Diagnostics

Diagnostic traces are off by default. Set `"validation_metrics": true` for a
local comparison. Close the stream normally to save `ux0:data/xcloud-rust/metrics.csv`.
Up to three previous sessions are retained. Remove the key to disable future collection.
Keep existing data private, especially files from earlier versions.

## Build

### 1. Install VitaSDK

GreenVita follows the official [VitaSDK/VDPM setup](https://github.com/vitasdk/vdpm).
On Arch Linux, install the host tools first:

```sh
sudo pacman -S --needed base-devel git cmake python wget patch p7zip tar pkgconf rustup
```

Then bootstrap VitaSDK and its port libraries:

```sh
git clone https://github.com/vitasdk/vdpm
cd vdpm
./bootstrap-vitasdk.sh

export VITASDK=/usr/local/vitasdk
export PATH="$VITASDK/bin:$PATH"

./install-all.sh
```

`install-all.sh` installs the Vita port libraries used by this project,
including SDL2 and Opus. The old vitaGL/vitaShaRK dependency list is not needed.

Add these exports to your shell profile so future terminals can find VitaSDK:

```sh
export VITASDK=/usr/local/vitasdk
export PATH="$VITASDK/bin:$PATH"
```

> [!TIP]
> On Windows, VitaSDK recommends following the Linux instructions through
> WSL2. MSYS2 is also supported by VDPM, but WSL2 is the simpler route.

### 2. Install the Rust tools

```sh
rustup toolchain install nightly
cargo +nightly install cargo-vita
```

See the official [`cargo-vita` documentation](https://github.com/vita-rust/cargo-vita)
for its complete command reference.

### 3. Build the VPK

From the GreenVita repository:

```sh
make vpk
```

The Makefile supplies the required Vita Rust flags. The resulting package is:

```text
target/armv7-sony-vita-newlibeabihf/release/green-vita.vpk
```

<details>
<summary>Building without Make</summary>

Unix-like shell:

```sh
RUSTFLAGS="-C target-feature=-neon" cargo +nightly vita build vpk --release
```

Windows PowerShell:

```powershell
$env:RUSTFLAGS = "-C target-feature=-neon"
cargo +nightly vita build vpk --release
```

The repository contains platform wrappers under [`tools/`](tools/) so Cargo can
find the Vita compiler, archiver, and pkg-config implementation on Unix and Windows.

</details>

## Develop On Hardware

For the commands below, install
[`vitacompanion`](https://github.com/devnoname120/vitacompanion) on the Vita and
leave its FTP server running.

### First installation

```sh
make upload-vpk VITA_IP=192.168.0.103
```

This uploads the package to `ux0:/data/green-vita.vpk`; it does not install it.
Open VitaShell and install that file once. To choose another upload directory:

```sh
make upload-vpk VITA_IP=192.168.0.103 VITA_UPLOAD_DIR=ux0:/downloads/
```

### Fast update and run

After the VPK is installed:

```sh
make update-run-vita VITA_IP=192.168.0.103
```

This rebuilds `eboot.bin`, replaces `ux0:/app/GVLAB0001/eboot.bin`, and starts
the application. `make run-vita VITA_IP=...` is an alias for the same command.

> [!CAUTION]
> The update command replaces only `eboot.bin`. Reinstall the complete VPK
> whenever package metadata or files under `static/` change.

<details>
<summary>FTP error 550: File not found</summary>

The destination directory must already exist. Install the VPK before using
`update-run-vita`, and make sure the upload directory passed through
`VITA_UPLOAD_DIR` exists on the Vita memory card.

</details>

## Credits

- [Day-OS/green-vita](https://github.com/day-os/green-vita), the founder of green-vita project this fork is based on.
- [Greenlight](https://github.com/unknownskl/greenlight), an open-source xCloud
  and Xbox home-streaming client that served as a protocol and UX reference
- [xbox-xcloud-player](https://github.com/unknownskl/xbox-xcloud-player), the
  WebRTC streaming library used by Greenlight and a key reference for xCloud
  and xHome session handling
- [Vita Moonlight](https://github.com/xyzz/vita-moonlight), a major reference
  for low-latency streaming and hardware video decoding on the PS Vita
- PS Vita icon used in the original GreenVita logo: "PS Vita" by Mark Davis from
  [The Noun Project](https://thenounproject.com/icon/ps-vita-203775/)
- [VitaSDK](https://vitasdk.org/) and the
  [vita-rust](https://github.com/vita-rust) ecosystem

GreenVita is an independent homebrew project and is not affiliated with or
endorsed by Microsoft, Xbox, Sony, or PlayStation.

## License

GreenVita is licensed under the [Mozilla Public License 2.0](LICENSE).
