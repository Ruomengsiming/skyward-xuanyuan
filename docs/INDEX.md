# 文档索引

本仓库基于 [kirklin/skyward](https://github.com/kirklin/skyward)（上游），面向**小米 15 Ultra
（代号 `xuanyuan`，HyperOS `OS4.0.5.0.XOACNXM`）**，并在其之上内置了 **Magisk（Stable + Alpha
双通道）与 SukiSU（预烘焙镜像）**，可以在 recovery 里一键安装到 `init_boot`。

它作为**独立仓库**发布而不是 GitHub fork：GitHub 每个上游每个账号只允许一个 fork，而本账号已有另一个
机型的 fork。本仓库的提交历史仍基于上游，并在文中注明改动范围。

上游文档（功能、架构、设计取舍）请看仓库根目录的 [README.md](../README.md) 与
[README.zh-CN.md](../README.zh-CN.md)；本目录只写本分支新增与改动的内容。

## 从哪里开始

| 你的目的 | 读这份 |
| --- | --- |
| 想知道这台机器上加了什么、为什么这么加 | [magisk.md](magisk.md) |
| 想了解 SukiSU 的预烘焙集成、内核判别与回退 | [sukisu.md](sukisu.md) |
| 想自己从零构建出可刷的镜像 | [build.md](build.md) |
| 想知道设备适配改了什么、怎么刷、怎么回退 | [xuanyuan-port.md](xuanyuan-port.md) |
| 想确认这些结论有没有证据 | [verification.md](verification.md) |
| 想知道发布前清掉了哪些敏感信息 | [privacy.md](privacy.md) |
| 换机器接续、想知道上一轮做到哪与下一步做什么 | [handoff.md](handoff.md) |
| 接着攻蜂窝下行（当前主交接） | [handoff-20261225-cellular.md](handoff-20261225-cellular.md) |
| 蜂窝下行的结论与证据汇总 | [cellular-downlink-results.md](cellular-downlink-results.md) |
| 蜂窝数据已打通：四处改动、双卡与 PIN 界面、上机验证 | [cellular-conclusion.md](cellular-conclusion.md) |
| 想知道每轮 dial 后为什么整机复位 | [reboot-forensics.md](reboot-forensics.md) |
| 真机调试时不想因为复位丢掉日志 | [debug-logging.md](debug-logging.md) |

## 文档一览

| 文件 | 内容 | 读者 |
| --- | --- | --- |
| [magisk.md](magisk.md) | Magisk 集成设计：工具怎么内置、一键安装为什么写 `init_boot` 而不是 `boot`、双通道怎么选、界面与运行时职责、风险与回滚 | 想理解或修改集成方式的人 |
| [sukisu.md](sukisu.md) | SukiSU 集成设计：预烘焙镜像从哪来、为什么只在设备内核精确匹配时才刷、安装与卸载目标、与 Magisk 的二选一关系、风险与回退 | 想理解或修改 SukiSU 集成的人 |
| [build.md](build.md) | 构建手册：工具链与版本、Android NDK 的两个已知坑、三条构建命令、打包镜像、产物校验、CI 门禁 | 要自己出镜像的人 |
| [xuanyuan-port.md](xuanyuan-port.md) | 设备适配：机型与内核参数、与上游 `xuanyuan.toml` 的差异、分区布局、刷写与备份、与 Magisk 的关系 | 在真机上操作的人 |
| [verification.md](verification.md) | 验证记录：单元测试、真实镜像 round-trip、真机加载实测、静态检查结果，以及尚未验证的部分 | 想核对结论的人 |
| [privacy.md](privacy.md) | 发布前审计：被移除的内容、保留的内容及理由、审计方法与可复现命令 | 关心仓库卫生的人 |
| [handoff.md](handoff.md) | 交接：环境与入口、已合入的改动、蜂窝与充电已确认的事实（含**被证伪的判据**）、SIM 与双卡现状、踩过的坑、下一步优先级 | 换机器继续开发的人 |
| [handoff-20261225-cellular.md](handoff-20261225-cellular.md) | **蜂窝下行主交接**（2026-12-25，只覆盖当天会话）：下行不通但方向已从「路由选错」转到「上行包在 IPA 内被丢」；本轮已提交并验证生效的三处修正（`rx-checksum` 名字、GRO_HW 换掉 ingress client、rt 规则带 QMAP 头）；已定位、已改代码、尚未验证的第四处（上行过滤规则的竞态）；被推翻的旧结论；下一步排查顺序 | 接着攻下行的人 |
| [handoff-xuanyuan-cellular.md](handoff-xuanyuan-cellular.md) | 蜂窝下行的**上一版主交接**（2026-12-24 重写）：目标与现状、环境、硬约束、固定流程、已知结论、下一步、踩过的坑、日志落盘。其中若干判断已被 2026-12-25 的会话推翻，见上一份 §4 | 想知道来龙去脉的人 |
| [cellular-downlink-results.md](cellular-downlink-results.md) | **蜂窝下行的唯一结论汇总**（2026-12-24 合并七份增量文档，2026-12-25 增补 §10）：可依赖事实、已排除假设及证据、Android 参照值、因果链、作战顺序、红线；§10 是第 16 轮的 client→pipe 全表与三条被推翻的旧结论 | 要查「这件事是不是已经试过」的人 |
| [reboot-forensics.md](reboot-forensics.md) | **每轮 `--dial` 后约 88 s 整机复位的取证**（2026-12-25）：mtdoops/oops 分区与 pstore 双双无记录 → 内核没参与关机的硬件级复位；已排除 hang_detect、modem SSR、主动 reboot；含 oops 分区的只读采集方法 | 又被复位打断、想查清原因的人 |
| [handoff-20261223-p1.md](handoff-20261223-p1.md) | P1 下行专项的**历史**记录（2026-12-23）。其中若干结论已被 2026-12-24 的取证推翻，开头有横幅说明；只作背景与操作坑清单 | 想知道来龙去脉的人 |
| [debug-logging.md](debug-logging.md) | 真机调试的日志落盘方法：为什么落 `/data`、为什么必须 `sync`、开跑前与结束前的完整快照、系统日志的探测式采集、容量管理，以及在 xuanyuan 蜂窝调试里抓到崩溃那一刻的实证 | 要在真机上跑长任务的人 |

## 一分钟速览

- **加了什么**：Magisk 的双通道工具内置在 recovery ramdisk（`system/bin/magisk/`、
  `system/bin/magisk-alpha/`）；一键安装把当前槽的 `init_boot`（GKI 设备 Magisk 要改的镜像）
  打补丁后写回，不需要重新编译内核。
- **SukiSU 也内置**：用官方 SukiSU-Nova v3.0.0 对原厂 `init_boot` 打补丁得到的**预烘焙镜像**
  放在 `system/bin/sukisu/`（连同原厂镜像一起）；安装写回当前槽 `init_boot`，卸载写回原厂镜像。
  设备内核不精确匹配时**拒绝刷入**（见 [sukisu.md](sukisu.md#4-内核判别精确匹配fail-closed)）。
- **镜像怎么出**：`skyward-pack recovery … --magisk-dir devices/xuanyuan/magisk --magisk-alpha-dir devices/xuanyuan/magisk-alpha --sukisu-dir devices/xuanyuan/sukisu --out <image>`。
- **CI 自动出**：推送到任意分支后，GitHub Actions 自动构建并上传本设备的 recovery zip（`recovery`
  job 对每个 `devices/*.toml` 跑一次），见 [build.md](build.md#8-ci-自动产出)。产物**匿名**（不烤 token）。
- **页面怎么交互**：Magisk/SukiSU 状态行**直接展示**（不再可点）；一键安装与模块删除都**折出子菜单 +
  滑动确认**，模块不会单击即删；Magisk 与 SukiSU **互斥**（同一 `init_boot`，装一个替换另一个）。
- **改了什么**：新增 `crates/skyward/src/magisk.rs`、`crates/skyward-ui/src/app/magisk.rs`、
  `crates/skyward-net/src/magisk.rs`、`crates/skyward/src/sukisu.rs`、
  `crates/skyward-ui/src/app/sukisu.rs` 与 15 个语言文件的 `[magisk]`、`[sukisu]` 键；新增
  `devices/xuanyuan/{magisk,magisk-alpha,sukisu}/`。完整清单见 `git status` 与 `git show --stat HEAD`。
- **还没做**：在线**更新** Magisk / SukiSU 本体（页面只报告最新版，预烘焙镜像需重新构建，见
  [magisk.md](magisk.md) 与 [sukisu.md](sukisu.md)）；以及 `init_boot` 被改写后的系统侧完整
  round-trip（见 [verification.md](verification.md#尚未验证的部分)）。recovery 页面行为已在真机验证
  （build #5，见 [verification.md](verification.md#5-真机验证build-5)）。

## 许可

本分支与上游一致，采用 **AGPL-3.0-or-later**，见 [LICENSE](../LICENSE)。
Magisk 及其工具由 Magisk 项目按其自身许可（GPL-2.0）分发，本仓库提交的二进制派生自该项目，
按同一许可（GPL-2.0）分发。SukiSU 的预烘焙镜像派生自 **SukiSU-Nova v3.0.0**（GPL-2.0）与本机原厂
`init_boot`，同样随 `devices/xuanyuan/sukisu/` 提交。
