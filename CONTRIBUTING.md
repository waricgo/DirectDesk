# Contributing to DirectDesk

Contributions, bug reports, platform testing (especially Linux X11/Wayland and macOS), and translations are welcome!

## Development Setup & Verification

### Desktop Client (`desktop-rust/`)
- Requires Rust stable (`1.80+`) and static `libopus` (`tools/build-opus.sh` on macOS/Linux, or MinGW64 CMake build on Windows).
- Run unit tests before opening a PR:
  ```bash
  cd desktop-rust
  cargo test
  ```

### Android / Android TV App (`android-app/`)
- Requires JDK 17, Android SDK (API 34), and Gradle 8.7.
- Run unit tests:
  ```bash
  cd android-app
  gradle testDebugUnitTest
  ```

## Contribution Rules

1. **Never commit secrets or local artifacts**: Do not commit `.jks` keystores, `signing.properties`, `.env` files, real IP addresses, credentials, or screen recordings.
2. **Keep translations in sync**: When adding UI keys to `protocol/locales.json`, mirror them to `android-app/app/src/main/assets/locales.json` and run `cargo test` (`all_referenced_translation_keys_exist_in_locales` verifies key coverage automatically).
3. **License**: By submitting a pull request, you agree that your contributions will be licensed under the repository's [MIT License](LICENSE).
