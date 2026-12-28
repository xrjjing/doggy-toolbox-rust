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

app="$out/狗狗百宝箱.app"
contents="$app/Contents"
resources="$contents/Resources"
sdk="$resources/sdk"
mkdir -p "$contents/MacOS" "$sdk"
cp LICENSE "$resources/LICENSE"
# 包内只带自有桥接脚本，Node、依赖包和本机 Agent 可执行文件都不随包分发。
for script in sdk/*.mjs; do
    case "$script" in
        *.test.mjs) continue ;;
    esac
    cp "$script" "$sdk/"
done
test -f "$sdk/bridge.mjs"
test -f "$sdk/permissions.mjs"
test -z "$(find "$sdk" -mindepth 1 ! -name '*.mjs')"
test -z "$(find "$sdk" -name '*.test.mjs')"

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
