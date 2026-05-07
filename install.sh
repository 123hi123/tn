#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")"

echo "=== TN — Test Node 安裝 ==="
echo ""

if ! command -v cargo &>/dev/null; then
    echo "正在安裝 Rust..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    source "$HOME/.cargo/env"
fi

echo "正在編譯..."
cargo build --release

BIN=$(cargo metadata --format-version 1 --no-deps 2>/dev/null | grep -oP '"target_directory":"\K[^"]+' || echo "target")/release/tn
[ -f "$BIN" ] || BIN="target/release/tn"

sudo cp "$BIN" /usr/local/bin/tn
echo ""
echo "安裝完成！"
echo ""
echo "用法: tn <clash_subscription_url>"
echo "      tn <url> -d 600 -i 20    # 測 10 分鐘，每 20 秒採樣"
echo "      tn --help"
