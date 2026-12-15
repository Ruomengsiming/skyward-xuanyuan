# 文档索引

本仓库基于 [kirklin/skyward](https://github.com/kirklin/skyward)（上游），面向**小米 15 Ultra
（代号 `xuanyuan`，HyperOS `OS4.0.5.0.XOACNXM`）**，并在其之上增加了 **KernelSU 内核模块的管理界面**。

它作为**独立仓库**发布而不是 GitHub fork：GitHub 每个上游每个账号只允许一个 fork，而本账号已有另一个
机型的 fork。本仓库的提交历史仍基于上游，并在文中注明改动范围。

上游文档（功能、架构、设计取舍）请看仓库根目录的 [README.md](../README.md) 与
[README.zh-CN.md](../README.zh-CN.md)；本目录只写本分支新增与改动的内容。

## 从哪里开始

| 你的目的 | 读这份 |
| --- | --- |
| 想知道这台机器上加了什么、为什么这么加 | [kernelsu.md](kernelsu.md) |
| 想自己从零构建出可刷的镜像 | [build.md](build.md) |
| 想知道设备适配改了什么、怎么刷、怎么回退 | [xuanyuan-port.md](xuanyuan-port.md) |
| 想确认这些结论有没有证据 | [verification.md](verification.md) |
| 想知道发布前清掉了哪些敏感信息 | [privacy.md](privacy.md) |

## 文档一览

| 文件 | 内容 | 读者 |
| --- | --- | --- |
| [kernelsu.md](kernelsu.md) | KernelSU 集成设计：为什么用可加载内核模块、模块注入 vendor_boot 的位置与格式、加载机制与 KMI 兼容性依据、界面与运行时职责、风险与回滚 | 想理解或修改集成方式的人 |
| [build.md](build.md) | 构建手册：工具链与版本、Android NDK 的两个已知坑、三条构建命令、打包镜像、产物校验、CI 门禁 | 要自己出镜像的人 |
| [xuanyuan-port.md](xuanyuan-port.md) | 设备适配：机型与内核参数、与上游 `xuanyuan.toml` 的差异、分区布局、刷写与备份、与 KernelSU 的关系 | 在真机上操作的人 |
| [verification.md](verification.md) | 验证记录：单元测试、真实镜像 round-trip、真实模块注入、真机加载实测、静态检查结果，以及尚未验证的部分 | 想核对结论的人 |
| [privacy.md](privacy.md) | 发布前审计：被移除的内容、保留的内容及理由、审计方法与可复现命令 | 关心仓库卫生的人 |

## 一分钟速览

- **加了什么**：`skyward-bootimg` 能读写 vendor_boot；新 crate `skyward-kernelsu` 负责把
  `kernelsu.ko` 写进 vendor boot 镜像的 vendor ramdisk 并登记到 `lib/modules/modules.load`；
  recovery 界面里多了一个 **KernelSU** 页面，可以安装、卸载、开关它管理的模块。
- **镜像怎么出**：`skyward-pack recovery … --kernelsu kernelsu.ko --out <image>`。
- **改了什么**：33 个文件，+752 / −11 行（不含本文档）。完整清单见 `git show --stat HEAD`。
- **没做什么**：在线更新内核模块、以及刷入真机后的界面实测，都还没做（见
  [verification.md](verification.md#尚未验证的部分)）。

## 许可

本分支与上游一致，采用 **AGPL-3.0-or-later**，见 [LICENSE](../LICENSE)。
KernelSU 的内核模块与用户态组件由 KernelSU 项目按其自身许可（GPL-2.0）分发，本仓库不重新分发其二进制。
