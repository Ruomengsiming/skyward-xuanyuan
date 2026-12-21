#!/bin/sh
# 环境自检 —— 换机器后先跑这个，缺什么一目了然。
#
#   wsl.exe -e bash scripts/check-env.sh
#
# 也可在任意 Linux 上跑：sh scripts/check-env.sh

fail=0
ok()   { printf '  [ OK ] %s\n' "$1"; }
bad()  { printf '  [FAIL] %s\n' "$1"; fail=$((fail+1)); }
warn() { printf '  [warn] %s\n' "$1"; }

say() { printf '\n== %s ==\n' "$1"; }

# 非交互 shell 不会读 ~/.bashrc，把 cargo 的目录补进来
if [ -d "$HOME/.cargo/bin" ]; then
    case ":$PATH:" in
        *":$HOME/.cargo/bin:"*) ;;
        *) PATH="$HOME/.cargo/bin:$PATH"; export PATH ;;
    esac
fi

say "系统"
printf '  %s\n' "$(uname -srm 2>/dev/null || echo unknown)"
if grep -qi microsoft /proc/version 2>/dev/null; then
    ok "运行在 WSL 中"
else
    warn "不在 WSL 中；Windows 上无法编译本工程（Unix-only）"
fi

say "Rust 工具链"
if command -v cargo >/dev/null 2>&1; then
    ok "$(cargo --version 2>/dev/null)"
else
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        bad "cargo 存在但不在 PATH：export PATH=\"\$HOME/.cargo/bin:\$PATH\""
    else
        bad "找不到 cargo —— 装 Rust：https://rustup.rs"
    fi
fi
if command -v rustc >/dev/null 2>&1; then
    ok "$(rustc --version 2>/dev/null)"
else
    bad "找不到 rustc"
fi
if command -v rustup >/dev/null 2>&1; then
    printf '  已装 target: %s\n' "$(rustup target list --installed 2>/dev/null | tr '\n' ' ')"
    if rustup target list --installed 2>/dev/null | grep -qx 'aarch64-linux-android'; then
        ok "aarch64-linux-android target 已装"
    else
        bad "缺 aarch64-linux-android target：rustup target add aarch64-linux-android"
    fi
fi

say "Android NDK"
ndk="${ANDROID_NDK_HOME:-}"
if [ -z "$ndk" ] && [ -d "$HOME/android-ndk-r29" ]; then
    ndk="$HOME/android-ndk-r29"
    warn "ANDROID_NDK_HOME 未设置，但 \$HOME/android-ndk-r29 存在"
fi
if [ -n "$ndk" ] && [ -d "$ndk" ]; then
    ok "NDK 在 $ndk"
    export ANDROID_NDK_HOME="$ndk"
else
    bad "找不到 NDK —— 设置 ANDROID_NDK_HOME，或放到 \$HOME/android-ndk-r29"
fi
if command -v cargo-ndk >/dev/null 2>&1; then
    ok "cargo-ndk $(cargo ndk --version 2>&1 | head -1)"
else
    bad "找不到 cargo-ndk：cargo install cargo-ndk"
fi

say "主机侧设备工具"
for t in adb fastboot; do
    if command -v "$t" >/dev/null 2>&1; then
        ok "$t 在 $(command -v "$t")"
    else
        warn "本机找不到 $t（Windows 侧装了即可；真机操作在 PowerShell 里做）"
    fi
done

say "构建用 token（可选，不随仓库同步）"
token="${SKYWARD_TOKEN_FILE:-$HOME/.config/skyward/github-token}"
if [ -n "$SKYWARD_TOKEN_FILE" ] && [ -f "$SKYWARD_TOKEN_FILE" ]; then
    ok "token 文件存在（$SKYWARD_TOKEN_FILE，$(( $(wc -c < "$SKYWARD_TOKEN_FILE") )) 字节）"
elif [ -f "$token" ]; then
    ok "token 文件存在（$token）"
else
    warn "没有 token 文件；构建将是匿名的（公开产物本就应该匿名）"
    warn "要烤入 token：把文件放好并设 SKYWARD_TOKEN_FILE=<路径>"
fi

say "网络（WSL 的 DNS 每次重启会失效）"
if getent hosts static.crates.io >/dev/null 2>&1; then
    ok "DNS 可用"
else
    bad "DNS 不可用 —— wsl -u root -- bash -c \"printf 'nameserver 8.8.8.8\\n' > /etc/resolv.conf\""
fi

say "仓库"
if command -v git >/dev/null 2>&1; then
    ok "git $(git --version 2>/dev/null | cut -d' ' -f3)"
    if [ -d .git ] || git rev-parse --git-dir >/dev/null 2>&1; then
        printf '  分支: %s\n' "$(git branch --show-current 2>/dev/null)"
        printf '  提交: %s\n' "$(git log --oneline -1 2>/dev/null)"
        if [ -n "$(git status --porcelain 2>/dev/null)" ]; then
            warn "工作区有未提交改动 —— 换机器前记得 commit 并 push"
        else
            ok "工作区干净"
        fi
    else
        warn "当前目录不是 git 仓库"
    fi
else
    bad "找不到 git"
fi

say "结论"
if [ "$fail" -eq 0 ]; then
    printf '  %d 项失败 —— 环境齐了，可以构建。\n' "$fail"
    exit 0
else
    printf '  %d 项失败 —— 按上面的提示补齐。\n' "$fail"
    exit 1
fi
