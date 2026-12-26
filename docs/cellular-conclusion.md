# 蜂窝数据在 Skyward 下打通 — 结论（2026-12-26）

给接手的人。此前的过程性文档是 `cellular-downlink-results.md`（§1–§11，到 12-25 为止）与
`handoff-20261225-cellular.md`。本文件只写最终结论与仍未收尾的事。

## 1. 现状

**数据链路打通**：在 Xiaomi 15 Ultra（xuanyuan / SM8750）的 Skyward recovery 里，
注册 → 拿 IP → DNS → ICMP 全程可用。

实测（镜像 `out/skyward-xuanyuan-modecycle-20261226.img`，sha256 `c30ed76e…`，两槽已刷）：

```
connected: the CMNET … rmnet_skyward holds 100.189.244.23 /32 …
4 packets transmitted, 4 received, 0% packet loss
round-trip min/avg/max = 33/73/106 ms
rx_packets delta = 4
```

冷启动（`fastboot` 直接进 recovery、全程没有起 Android）与「先起 Android 再进 recovery」两条路径
都能注册并拨通。

## 2. 四处改动（缺一不可）

| 环节 | 原来 | 现在 | 为什么 |
|---|---|---|---|
| 上行 | egress format 走旧 ioctl，APQ 判定分支回成功却不建 pipe（`ipa_tx_dp:2440 pipe 2 not valid`） | 走 V2 请求 `ipa_egress_v2`（ioctl `0x89fe`），并在 `APPS_WAN_PROD`(34) 上自装一条 `act=3` 的 exception 规则 | 不建 pipe 就没有上行 |
| 下行 | `INGRESS_FORMATS = 0x1e`（无 `AGG_DATA`） | `0x3e`（带 `AGG_DATA`） | 不带该位时驱动自己在 IPA 里拆聚合、按 32 字节 packet status 头解析；这块硬件给的头与假设不符（`trace_pipe` 抓到前 8 字节 `01 00 10 07 08 00 0E 00`），`skb_pull` 反复下溢 → `kernel BUG at include/linux/skbuff.h:2658`、`lr ipa3_wan_rx_pyld_hdlr` |
| 下行 | rmnet 链路只有内核默认的 `INGRESS_DEAGGREGATION` | 建链时加 `IFLA_RMNET_FLAGS` = `0x11`（`INGRESS_DEAGGREGATION` \| `INGRESS_MAP_CKSUMV5`） | IPA 开了校验和 offload，帧是 **MAP 头(4B) + v5 校验和头(4B) + 载荷**；rmnet 只剥 4 字节，把校验和头当成 IP 头 → 首半字节不是 4 → `__netif_receive_skb_core` 丢弃（`rx_dropped++`、`Ip InReceives=0`） |
| 注册 | modem 报 online 却没 radio 时，`force_online` 把 online 再发一遍（空操作） | `force_online` 改成真正的模式循环：`DMS SetOperatingMode` 低功耗(0x01) → 2 s → online(0x00) | `registration=not registered packet=detached radio=none` 持续到预算耗尽；只有离开在线模式再回来才重启搜网 |
| 复位 | modem 断言后 remoteproc 恢复要 `request_firmware(modem.mdt)`，而固件路径开关已被恢复成 `/odm/firmware/o8`（没有 modem.mdt）→ `request_firmware failed -2` → `qcom_check_ssr_status` panic → 看门狗复位 | 新增 `stage_firmware()`：建 `/tmp/skyward-fw`，把 `/vendor/modem_firmware/image` 与 `/vendor/firmware_mnt/image` 两套固件全部符号链接进去，开关指向它并**保持不动** | 实测 modem 断言后 SSR 成功（`remote processor 4080000.remoteproc-mss is now up`），手机不复位 |

## 3. 仍存在的限制（未在本次范围内解决）

1. **modem 仍会断言**：连接约 178 s 后 modem 固件报
   `rtsar_framework.c:3546:Smart Transmit License Check Failure Code (1, 1, 1)` 并崩溃。
   recovery 里没有 SAR 守护进程（`/vendor/bin/qsap_sensors` 因缺 sensors QMI 服务起不来），
   所以这个许可证校验过不去。**SSR 能自愈（手机不复位），但数据呼叫会断，需要重新拨号。**
   要长期不掉线，得让 modem 不触发这个校验，或由上层在 SSR 后自动重拨。
2. **APN 偶发为空**：一轮里出现过 `apn: FAILED: no APN to dial with … Name one with --apn`
   （卡上 0x002c / 0x002a 的 APN 列表都没读出来），同一轮注册是成功的。属于另一个间歇性问题，
   尚未定位。

## 4. 工程状态

- 改动已提交：`15f613b fix(cellular): bring the data call up end to end, and keep the phone up when the modem resets`。
- 三项门禁通过：`cargo clippy --locked --workspace --all-targets -- -D warnings`、
  `cargo test --locked --workspace`、`cargo ndk … clippy … -D warnings`。
- 复现步骤（设备侧）：`modem-cycle.sh` → `dial-pmstats.sh`；`run.conf` 里 `SUB=2`、`MAXTRY=3`。
  冷启动与热启动均可，不再需要「先起 Android」。

## 5. 调试方法论（这次学到的，省得重走）

- **kprobe 只能等模块加载后挂**：`ipam` 的符号在 dial 载入模块前不在 `/proc/kallsyms`；
  recovery 开机默认不挂 tracefs，脚本里要先 `mount -t tracefs tracefs /sys/kernel/tracing`。
  fetchargs 形式 `st=+0($arg1):u64` 可用。
- **抓崩溃前最后几毫秒必须用 `trace_pipe`**：`cat trace_pipe >> /data/... &` + 每 0.2 s `sync`。
  按定时抄 `trace` 会漏掉崩溃前几十毫秒的事件。
- **判断下行是否真通**：看 `ping` 结果 + `rmnet_skyward` 的 `rx_packets`/`rx_bytes`；
  `rx_dropped` 与 `/proc/net/snmp` 的 `Ip InReceives` 用来区分「到了网卡」还是「进了 IP」。
- **手机「消失」先查 adb server**：`adb devices` 空但 `Get-PnpDevice` 里还有
  `Android ADB Interface … 22DDC3A6` 时，是 adb server 挂了，不是手机重启。
