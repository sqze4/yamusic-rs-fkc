<div align="center">

<img src="docs/logo.png" width="100" alt="">

# Yandex Music RS + F_ckCensor

Unofficial Yandex Music client for Android, Windows x64, and Linux x64. Includes catalog restoration and local audio replacement.

[Русский](README.md) · **English**

</div>

## Download

Download [Android](https://github.com/sqze4/yamusic-rs-fkc/releases/tag/v1.2.1-fkc.4) or [Windows and Linux](https://github.com/sqze4/yamusic-rs-fkc/releases/tag/v1.2.1-fkc.1).

| Platform | Package |
| --- | --- |
| Android 8+, ARM64 | `yamusic-rs-fkc-arm64-v8a.apk` |
| Windows x64 | `yamusic-rs-fkc-windows-x64.zip` |
| Linux x64 | `yamusic-rs-fkc-linux-x64.tar.gz` |

For Android, allow APK installation in your browser or file manager, install the package, and sign in with the code shown by the app at [ya.ru/device](https://ya.ru/device). On desktop, run the executable from the extracted archive.

The Android app is installed separately from other Yandex Music clients. Windows and Linux builds share the same profile with the original RS client, so close the other client before launching this fork. Full-length tracks require Yandex Plus.

## F_ckCensor

Enable **Settings → F_ckCensor** to use the catalog replacement database. The app checks for updates periodically and offers a manual refresh. Search can include artists, albums, and tracks from the database.

Local track replacement is available on desktop. Choose **Replace track** from a track menu. The selected file is stored on that computer and takes effect the next time playback starts. Choose **Remove file replacement** to clear the mapping. The audio file itself is kept.

## Build

Requirements are Rust stable 1.95 or newer. Windows builds need Visual Studio C++ Build Tools and the Windows SDK. Linux build dependencies are listed in [the desktop workflow](.github/workflows/build.yml).

```sh
cargo test --locked --workspace --profile fast
```

Build desktop packages with `./build-windows.ps1` on Windows, or on Linux:

```sh
cargo build --locked --profile fast -p yamusic-rs --bin yamusic-rs
bash tools/package-linux.sh
```

For Android on Linux, install JDK 17, Android platform 35, build-tools 35.0.0, NDK 30.0.16248370, and the Rust target:

```sh
rustup target add aarch64-linux-android
bash tools/apk.sh
```

Set `JAVA_HOME` and `ANDROID_HOME` first. The APK is written to `target/apk/yamusic-rs-fkc-arm64-v8a.apk`. Builds without a release signing keystore use a temporary key and cannot update an install signed with a different key. See [tools/apk.sh](tools/apk.sh) for the keystore variables.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup and checks. The module map is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Changes are tested by GitHub Actions on Linux and Windows, with a separate Android workflow.

## Project and license

This is an unofficial project and is not affiliated with Yandex. The desktop client is based on [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs). F_ckCensor format and database are maintained separately by their respective projects.

Client code is licensed under [GPL-3.0-only](LICENSE). Rust logo attribution is listed in the license and project documentation.
