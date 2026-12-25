# 构建手册

从零构建出可刷入的 recovery 镜像。上游 CI 的构建命令见 `.github/workflows/build.yml`，本文是把它
搬到本机、并内置 Magisk（Stable + Alpha 双通道）的完整版。

## 1. 前置

| 项 | 版本 / 说明 |
| --- | --- |
| Rust | 由 `rust-toolchain.toml` 固定为 **1.100.0**，含 `aarch64-linux-android` target 与 clippy |
| Android NDK | **r29**（CI 用 `nttld/setup-ndk` 的 r29） |
| cargo-ndk | **4.1.2**（`cargo install cargo-ndk --version 4.1.2 --locked`） |
| 宿主机 | **Linux 或 WSL**。Windows 上无法构建：`skyward-bootimg` 用了 Unix 专属 API（权限位、
  `symlink`、`mknod`） |
| Magisk 工具 | 已随仓库提供：`devices/xuanyuan/magisk/`（Stable）与 `devices/xuanyuan/magisk-alpha/`（Alpha），
  见 [magisk.md](magisk.md#2-工具从哪来)。无需单独构建 |

## 2. Android NDK 的三个坑

这两个坑都会表现为 `clang-21: error: no input files` 或 `Permission denied`，但原因不同。

**(a) 用 Python 的 `zipfile` 解压 NDK，符号链接会变成普通文件。** NDK 的 `clang` 是个包装脚本，
内容是 `clang-21`；一旦它变成普通文本文件，执行时参数就丢了。检查与修复：

```bash
TC=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64
ls -l "$TC/bin/clang"            # 应当是 lrwxrwxrwx … -> clang-21
# 把"内容是目标名"的小文本文件重新变成符号链接
for f in "$TC/bin"/*; do
    [ -f "$f" ] && [ ! -L "$f" ] || continue
    [ "$(stat -c %s "$f")" -gt 64 ] && continue
    body=$(head -c 64 "$f" | tr -d '\r\n')
    [ -e "$TC/bin/$body" ] && rm -f "$f" && ln -s "$body" "$f"
done
chmod -R u+rwX "$ANDROID_NDK_HOME"
"$TC/bin/clang" --version
```

**(b) NDK 的 bin 目录必须在 `PATH` 最前面**，且 `cc` crate 读的是**带连字符**的变量名
（`CC_aarch64-linux-android`），而 bash 的变量名不能带连字符，只能用 `env` 传。

**(c) `ANDROID_NDK_HOME` 必须指向含 `toolchains/llvm/prebuilt/linux-x86_64/bin/` 的 NDK 根目录。**
若它指向的目录只有 `AndroidVersion.txt`/`include`/`lib`/`libexec`（缺 `bin/`，常见于把
`$HOME/android-ndk-r29` 解压到一半，或指到了 NDK 的顶层父目录），cargo 会在 `cc` 脚本处失败。
确认：
`ls "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android*-clang"`。

## 3. 构建

把下面这段放进一个脚本，`source` 后再执行三条构建命令：

```bash
export ANDROID_NDK_HOME=/path/to/android-ndk-r29
TC=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64
CLANG=$TC/bin/aarch64-linux-android30-clang
export PATH="$TC/bin:$PATH"
export CC_aarch64_linux_android=$CLANG
export CXX_aarch64_linux_android=$TC/bin/aarch64-linux-android30-clang++
export AR_aarch64_linux_android=$TC/bin/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CLANG
ndk() { env "CC_aarch64-linux-android=$CLANG" \
            "CXX_aarch64-linux-android=$TC/bin/aarch64-linux-android30-clang++" \
            "AR_aarch64-linux-android=$TC/bin/llvm-ar" "$@"; }
```

```bash
# 1) recovery 本体（跑在手机上）
ndk cargo build --locked --release -p skyward --target aarch64-linux-android

# 2) 第二系统的首程序（静态链接：它运行在任何系统库加载之前）
ndk env RUSTFLAGS='-C target-feature=+crt-static' \
    cargo build --locked --release -p skyward-system-init \
    --target aarch64-linux-android --target-dir target/system-init

# 3) 打包器（跑在电脑上）
cargo build --locked --release -p skyward-pack
```

产物：

| 路径 | 用途 | 约 |
| --- | --- | --- |
| `target/aarch64-linux-android/release/skyward` | recovery 本体 | 11 MB |
| `target/system-init/aarch64-linux-android/release/system-init` | 第二系统首程序 | 1 MB |
| `target/release/skyward-pack` | 打包器 | 4.5 MB |

## 4. 打包镜像

先取得**原厂 recovery 分区镜像**（整分区，末尾带 AVB footer）。两种来源：从本机备份取出，
或让打包器自己从原厂全量更新包里取：

```bash
# 打印该机型原厂版本、全量包地址与 recovery 分区 sha256
skyward-pack stock --config devices/xuanyuan.toml
# 只下载 recovery 分区并核对 sha256
skyward-pack stock --config devices/xuanyuan.toml --out stock/recovery.img
```

打包（**注意 `--magisk-dir` / `--magisk-alpha-dir` / `--sukisu-dir` 是本分支新增的参数**）：

```bash
skyward-pack recovery \
  --stock stock/recovery.img \
  --binary target/aarch64-linux-android/release/skyward \
  --system-init target/system-init/aarch64-linux-android/release/system-init \
  --config devices/xuanyuan.toml \
  --font resources/fonts/MiSansVF.ttf \
  --mono resources/fonts/KirkMono-Regular.ttf \
  --mono-license resources/fonts/KirkMono-OFL.txt \
  --magisk-dir devices/xuanyuan/magisk \
  --magisk-alpha-dir devices/xuanyuan/magisk-alpha \
  --sukisu-dir devices/xuanyuan/sukisu \
  --out out/skyward-xuanyuan-OS4.0.5.0.XOACNXM-magisk.img
```

不带这几个参数就出一个不含 Magisk/SukiSU 工具的镜像。本分支的 CI 会为所有设备统一带上这三个
参数，目录不存在时打包器自动跳过——所以只有提供了工具目录的机型（`xuanyuan`）会带上工具，
其余机型照旧。输出形如：

```
wrote out/skyward-xuanyuan-OS4.0.5.0.XOACNXM-magisk.img (0 bytes kernel, <ramdisk> bytes, 104857600 bytes in all)
```

`0 bytes kernel` 是正常的：vendor/stock recovery 的 ramdisk 与内核分居两个分区，这里只重打 ramdisk。
ramdisk 比不含 Magisk 时大约多出两个通道工具的体积（各约 1.5–1.7 MB）。

## 5. 校验产物

```bash
# 镜像里都有什么：Magisk 双通道工具应各在 system/bin/magisk/ 与 system/bin/magisk-alpha/
skyward-pack list out/skyward-xuanyuan-OS4.0.5.0.XOACNXM-magisk.img | grep 'system/bin/magisk'

# 取回 Magisk 主程序并核对，必须与仓库里的一致
skyward-pack cat out/skyward-xuanyuan-OS4.0.5.0.XOACNXM-magisk.img system/bin/magisk/magisk | sha256sum
sha256sum devices/xuanyuan/magisk/magisk
```

镜像尺寸应**正好等于 recovery 分区容量**（`xuanyuan` 为 `104857600` 字节）。

## 6. 质量门禁

与 CI 一致，三项都必须通过：

> **什么时候跑**：**迭代时不必跑**，收尾准备 push 时再跑（或者干脆让 CI 跑——CI 的 `check`
> job 就是下面这三条）。迭代循环（改代码 → 构建 → 刷机 → 量测）只需要 `touch
> crates/skyward-net/src/github.rs` + 三条构建命令；能编译就能跑。理由是 `cargo test`
> 跑全 workspace 最慢，而它覆盖的是解析与逻辑，ioctl 与 dial 这类真机路径一条都测不到。
> 一轮迭代因此从 8–10 分钟降到 3–4 分钟。

```bash
cargo clippy --locked --workspace --all-targets -- -D warnings          # 电脑端代码
cargo test --locked --workspace                                          # 电脑端测试
ndk cargo clippy --locked --workspace --all-targets \
    --target aarch64-linux-android -- -D warnings                        # 手机端代码
```

界面文案的键集在 `crates/skyward-ui/locales/*.toml`，**构建脚本要求所有语言与 `en.toml` 的键完全一致**：
新增一条文案必须 15 个语言文件一起加，否则 `skyward-ui` 的构建脚本会直接报错。

## 7. 常见失败

| 现象 | 原因 |
| --- | --- |
| `clang-21: error: no input files` | NDK 的符号链接被解压成了文本文件（§2a） |
| `ring` / `zstd-sys` 构建脚本失败 | 没设带连字符的 `CC_aarch64-linux-android`（§2b） |
| `Permission denied` 执行 clang | 解压时丢了执行位，`chmod -R u+x` |
| `Could not resolve host: index.crates.io`（WSL） | 先确认**路由器的全局代理**在跑。**红线：不要改 `/etc/resolv.conf`、`/etc/wsl.conf` 或代理环境变量**——本机走路由器全局代理，改本地网络配置只会打断它 |
| 文案构建报 `xx.toml lacks what en.toml has` | 新文案没同步到全部语言文件 |

## 8. CI 自动产出

推送到任意分支后，GitHub Actions 会自动构建并上传本设备的 recovery 镜像，不需要本地手工构建。
工作流在 `.github/workflows/build.yml`（`tag`、`check`、`tools`、`devices`、`recovery`、`release` 等 job）
与 `.github/actions/setup/action.yml`（统一装 Rust 1.100.0 + NDK r29 + cargo-ndk 4.1.2 + 依赖缓存）。

| job | 做什么 |
| --- | --- |
| `tag` | 仅打 `v*` tag 时：核对 tag 名与 `Cargo.toml` 的 `version` 一致，不一致直接失败，不发版 |
| `check` | **门槛**：`cargo clippy --locked --workspace --all-targets -- -D warnings`、`cargo test --locked --workspace`、`cargo ndk -t arm64-v8a --platform 30 clippy --locked --workspace --all-targets -- -D warnings`。任一失败则 CI 红，不产出镜像 |
| `tools` | 用 cargo-ndk 构建 `skyward` + `system-init`(static) + `skyward-pack`，上传 tools artifact |
| `devices` | 列出 `devices/*.toml`，为 `recovery` job 提供 matrix |
| `recovery` | matrix 每设备：`skyward-pack stock` 从**原厂包 URL**（设备配置里）取 `stock/recovery.img`（actions/cache 缓存）→ `skyward-pack recovery --magisk-dir --magisk-alpha-dir --sukisu-dir …` 打包 → zip → 上传 artifact |
| `release` | 仅打 `v*` tag：`gh release create` 发 zip + SHA256SUMS |

与本地构建的关系：

- **CI 的 `check` 就是 §6 的三项**，只是 android 侧用 `cargo ndk -t arm64-v8a --platform 30`（等价于 §3 的 `ndk` 函数）。
- **CI 自给自足**：`stock/recovery.img` 不进仓库（gitignore），CI 用 `skyward-pack stock` 从原厂包下载；
  构建工具（NDK/cargo-ndk）由 setup action 装。本地只需要改源码、推上去。
- **匿名产物**：CI 的 `recovery` 打包命令**不设 `SKYWARD_GITHUB_TOKEN`**，产物里的更新检查是匿名的
  （`skyward-net` 对匿名请求优雅降级）。**烤 token 只发生在本地**（`_andrel_token.sh`，供真机认证），
  token 永不进入 CI 或仓库（见 [privacy.md](privacy.md)）。这一分工让 CI 产物与本地产物行为一致，
  只是认证方式不同。
- **只对 `xuanyuan` 出带工具的镜像**：打包命令带 `--magisk-dir` 等参数，目录不存在时打包器自动跳过，
  所以只有提供了工具目录的机型（`xuanyuan`）会带上 Magisk/SukiSU，其余机型照旧（见 §4）。
- **不烤 token 的镜像也能装**：token 只用于开机后的 update 检查认证；没有 token 时页面仍可一键安装，
  只是检查更新会得到"未认证"之类的提示。
