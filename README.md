# CC-推しアラーム（CC-OshiAlerm）

推しの Twitch 配信開始をアラーム音で知らせる Windows 常駐アプリです。
旧版（Tauri + React / WebView）の仕様と画面デザインを、WebView を使わない Rust + Slint で作り直しました。

## ダウンロード
[Ver:2.0.0](https://github.com/CloudCandy-dev/CC-OshiAlerm-for-Twitch/releases/tag/2.0.0)
CC-OshiAlerm.zipをダウンロードして解凍してください。

## ビルド

```powershell
cargo build --release          # target/release/CC-OshiAlerm.exe（単体で動作）
cargo test                     # ユニットテスト
cargo test -- --ignored        # 実際の Twitch API に接続するテスト
```

- Rust 1.95 以上（Slint 1.19 の要件）
- 言語・テーマ・既定のアラーム音・アイコンはすべて exe に内蔵

## データの保存先

| ファイル | 内容 |
|---|---|
| `%APPDATA%\CC-OshiAlerm\config.json5` | 設定（JSON5） |
| `%APPDATA%\CC-OshiAlerm\secrets.dat` | Client Secret / ログイントークン（DPAPI で暗号化） |
| `%APPDATA%\CC-OshiAlerm\logs\app.log` | ログ（1MB × 最大5ファイル） |
| `%APPDATA%\CC-OshiAlerm\languages\*.json5` | 追加・上書き用の言語ファイル |
| `%APPDATA%\CC-OshiAlerm\themes\*.json5` | 追加・上書き用のテーマファイル |

exe と同じフォルダに `portable.txt` を置くと、`<exe のフォルダ>\data` に保存するポータブルモードになります。

旧版の `config.json5` をこのフォルダに置いて起動すると、新形式へ自動で移行します（Client Secret は暗号化して移動）。

## 起動オプション

- `--minimized` / `--autostart`: ウィンドウを出さずトレイで起動

## 構成

```
src/
  main.rs        起動・多重起動チェック
  app.rs         UI とスレッド・設定の結合（Controller）
  monitor.rs     配信監視スレッド（状態遷移検知・アクション実行）
  audio.rs       アラーム再生スレッド（rodio）
  twitch/api.rs  Helix / OAuth API（ureq, SChannel TLS）
  twitch/auth.rs 認証情報の管理（App Token / ユーザートークン・検証・更新）
  twitch/oauth.rs ログイン（ブラウザ方式・デバイスコード方式）
  config.rs      設定モデル・保存・旧形式からの移行
  secrets.rs     DPAPI 暗号化保存
  i18n.rs / theme.rs / tray.rs / platform.rs / logger.rs / notify.rs / paths.rs
ui/
  app.slint      メイン画面
  settings.slint 設定画面
  widgets.slint  共通部品（旧 CSS デザインを再現）
  theme.slint    テーマ色・アイコン・多言語の橋渡し
```

設計の詳細は [docs/design.md](docs/design.md) を参照してください。

## ライセンス

[MIT License](LICENSE)
