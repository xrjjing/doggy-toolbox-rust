#!/bin/bash
set -euo pipefail

if [[ $(uname -s) != Darwin || $(uname -m) != arm64 || $# != 1 ]]; then
    printf '用法：在 Apple Silicon Mac 上运行 bash scripts/package-macos.sh <尚不存在的输出目录>\n' >&2
    exit 1
fi

mkdir "$1"
out=$(cd "$1" && pwd -P)
root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"

node_dist=node-v24.24.0-darwin-arm64
node_sha=b44dda7ea8b483f634fc68905757ce3f75f20a52467d748a12dfc364eb605960
archive="$out/$node_dist.tar.xz"
curl --fail --silent --show-error --location --retry 2 --max-time 120 \
    "https://nodejs.org/dist/v24.24.0/$node_dist.tar.xz" -o "$archive"
printf '%s  %s\n' "$node_sha" "$archive" | shasum -a 256 -c -
tar -xf "$archive" -C "$out"
node_home="$out/$node_dist"

app="$out/狗狗百宝箱.app"
contents="$app/Contents"
resources="$contents/Resources"
sdk="$resources/sdk"
mkdir -p "$contents/MacOS" "$sdk"
cp "$node_home/bin/node" "$resources/node"
cp "$node_home/LICENSE" "$resources/Node-LICENSE"
cp LICENSE "$resources/LICENSE"
cp sdk/{bridge.mjs,permissions.mjs,package.json,package-lock.json} "$sdk/"

# 仅替换锁文件中的镜像主机，版本与完整性校验照旧。
"$resources/node" "$node_home/lib/node_modules/npm/bin/npm-cli.js" \
    --prefix "$sdk" --userconfig "$out/user.npmrc" --globalconfig "$out/global.npmrc" ci \
    --omit=dev --ignore-scripts --no-audit --no-fund \
    --registry=https://registry.npmjs.org --replace-registry-host=registry.npmmirror.com
"$resources/node" --check "$sdk/bridge.mjs"
test -x "$sdk/node_modules/@anthropic-ai/claude-agent-sdk-darwin-arm64/claude"
test -x "$sdk/node_modules/@openai/codex-darwin-arm64/vendor/aarch64-apple-darwin/bin/codex"

cargo build --locked --release --jobs 2 --target-dir "$root/target" --bin doggy-toolbox
cp "$root/target/release/doggy-toolbox" "$contents/MacOS/"
[[ $(lipo -archs "$contents/MacOS/doggy-toolbox") == arm64 ]]
sips -s format icns assets/brand.png --out "$resources/brand.icns"
version=$(awk -F '"' '/^version = / {print $2; exit}' Cargo.toml)
/usr/bin/plutil -create xml1 "$contents/Info.plist"
/usr/bin/plutil -insert CFBundleIdentifier -string com.xrjjing.doggy-toolbox "$contents/Info.plist"
/usr/bin/plutil -insert CFBundleName -string 狗狗百宝箱 "$contents/Info.plist"
/usr/bin/plutil -insert CFBundleExecutable -string doggy-toolbox "$contents/Info.plist"
/usr/bin/plutil -insert CFBundleIconFile -string brand.icns "$contents/Info.plist"
/usr/bin/plutil -insert CFBundlePackageType -string APPL "$contents/Info.plist"
/usr/bin/plutil -insert CFBundleShortVersionString -string "$version" "$contents/Info.plist"
/usr/bin/plutil -insert CFBundleVersion -string "$version" "$contents/Info.plist"
/usr/bin/codesign --sign - "$app"
/usr/bin/codesign --verify --strict "$app"
/usr/bin/ditto -c -k --norsrc --keepParent "$app" "$out/doggy-toolbox-macos-arm64.zip"
printf '打包完成：%s/doggy-toolbox-macos-arm64.zip\n' "$out"
