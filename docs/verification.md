# 验证记录

本文只写**实际跑过**的东西，以及它证明了什么、没证明什么。日期 2026-12-15，设备
小米 15 Ultra（`xuanyuan`），系统 `OS4.0.5.0.XOACNXM`。

## 1. 单元测试

| 范围 | 结果 |
| --- | --- |
| `skyward-bootimg` | 10 项通过（其中 2 项需要真实镜像，默认 `ignored`） |
| `skyward-kernelsu` | 5 项通过（其中 1 项需要真实镜像与真实模块，默认 `ignored`） |
| `skyward-ui`（KernelSU 页面） | 4 项通过：进入页面、未安装时给安装、已安装时给卸载与模块开关、读取失败时只给刷新 |
| 全工作区 | `cargo test --locked --workspace` 通过 |

覆盖的关键行为：

- vendor_boot v3/v4 的 round-trip：不加改动时**写回与原镜像逐字节一致**。
- ramdisk 变大时 DTB 整体后移且不被截断（`a_bigger_ramdisk_pushes_the_dtb_away_keeping_it_whole`）。
- 安装写进四处（ko 文件、`modules.load` 一行、`modules.dep` 一行、`header.vendor_ramdisk_size`）；
  重复安装不再追加；卸载把四处还原。
- 模块目录读取：`module.prop` 的 name/version/description、`disable`/`update`/`remove` 标记。

## 2. 真实镜像 round-trip

用设备备份出来的原厂 `vendor_boot_a.img`（100 663 296 字节）跑 ignored 测试：

| 项 | 值 |
| --- | --- |
| header | v4，`page_size` 4096，`header_size` 2128 |
| vendor ramdisk | 36 199 845 字节 |
| DTB | 4 113 008 字节 |
| 解析后的 ramdisk 条目 | 439 |
| 不修改写回 | 与原始前缀**逐字节一致** |

439 个条目里，顶层只有 `first_stage_ramdisk/` 与 `lib/`，`lib/modules/` 下是 `.ko` 与
`modules.load`、`modules.dep`——这正是选它作为注入点的依据。

## 3. 真实镜像 + 真实模块

用上面那份原厂镜像与构建出的 `kernelsu.ko`（4 932 872 字节）跑注入测试：

| 项 | 值 |
| --- | --- |
| 注入后 ramdisk 条目 | 440（439 + 1） |
| 注入后镜像内容 | 50 548 736 字节 |
| 摘除模块后 | 47 857 664 字节，`installed` 回到 `None` |

两个尺寸都远小于 100 MiB 的 `vendor_boot` 分区。

## 4. 真机加载实测

设备当时由 KernelSU 以**可加载模块**方式运行（`/proc/modules` 中有 `kernelsu`，
dmesg 持续输出 `KernelSU: sys_execve su found`）。在这个状态下执行：

```
insmod /data/local/tmp/kernelsu.ko   →   insmod: failed to load …: File exists
```

**这条返回说明什么**：`-EEXIST` 发生在"同名模块已在"这一步，而这一步在解析 ELF、vermagic 比较与
符号版本检查**之后**。因此它证明本模块过了那三道关（依据见
[kernelsu.md](kernelsu.md#4-开机时怎么加载以及为什么-kmi-对得上)）。

**它不证明什么**：它没有让本模块的初始化代码真正跑起来——同名模块先被拒了。要证明这一点需要先卸载
现有模块，而实测 `rmmod kernelsu` 返回 `Try again`（引用计数为 3，运行中的 KernelSU 不可卸载），
所以**本模块的 init 路径尚未在真机上跑过**。

> 附带记录：这台设备的 `fastboot fetch` 不可用，备份只能走系统内 `dd`（见
> [xuanyuan-port.md](xuanyuan-port.md#4-先备份再刷机)）。

## 5. 镜像打包校验

| 项 | 值 |
| --- | --- |
| 镜像 | 104 857 600 字节（= `recovery_a` 分区容量） |
| ramdisk | 54 253 121 字节 |
| `skyward-pack list` | 可见 `skyward/{system-init, device.toml, MiSansVF.ttf, KirkMono-Regular.ttf, KirkMono-OFL.txt, kernelsu.ko}` |
| `skyward-pack cat … skyward/kernelsu.ko \| sha256sum` | 与构建产物 `kernelsu.ko` 的 SHA-256 **一致** |

## 6. 静态检查

```
cargo clippy --locked --workspace --all-targets -- -D warnings                          → 通过
cargo clippy --locked --workspace --all-targets --target aarch64-linux-android -- -D warnings → 通过
```

## 尚未验证的部分

1. **刷入后的界面行为**：镜像已产出，但**尚未刷入设备**。安装/卸载/模块开关在真机上的表现、
   以及装完之后 KernelSU 是否真的在开机时加载成功，都还没有实测。
2. **本模块的初始化路径**：见第 4 节，被同名模块挡住了。
3. **其他固件版本**：只针对 `OS4.0.5.0.XOACNXM` 与其内核 `6.6.118` 验证过。换固件后
   KMI 小版本可能变化，需重新实测。
4. **在线更新**：未实现。

复现以上结论所需的命令见 [build.md](build.md#5-校验产物) 与
[build.md](build.md#6-质量门禁)。
