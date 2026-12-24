# 调试脚本

在手机上跑一次被测程序，同时把内核日志和系统日志持续搬到 `/data`，即使整机复位也不丢。
方法、理由与实测数字见 [docs/debug-logging.md](../../docs/debug-logging.md)。

## 怎么用

1. 把这几个文件推到设备的 `/data/local/tmp/skyward-debug/`（`chmod 755` 给 `.sh`）：

   ```
   dial-pmstats.sh  modem-cycle.sh  housekeep-survey.sh  housekeep-clean.sh
   ```

2. 把 `run.conf.example` 复制成 `/data/local/tmp/skyward-debug/run.conf` 并按需修改。
   不复制也能跑，脚本会用自带的默认值——**读到的值会打在 `run.log` 第一行**。

3. 先看占用，再跑：

   ```
   sh /data/local/tmp/skyward-debug/housekeep-survey.sh
   ```

4. 需要 modem 从零启动时先跑 `modem-cycle.sh`，再跑主脚本。

5. 跑完（或崩完）重启后，产物仍在 `/data/local/tmp/skyward-debug/logs/<时间戳>-<NAME>/`。
   空间不够时用 `housekeep-clean.sh` 清理，它保留最近两次并逐条记账。

## 产物

| 文件 | 内容 |
| --- | --- |
| `dmesg-full-at-start.txt` | 开跑前的完整内核缓冲区 |
| `dmesg-live.txt` | 每 2 秒增量追加的内核日志，每轮 `sync` |
| `logcat-live.txt` | 系统日志流（设备没有 `logcat` 时会明说而不是失败） |
| `dmesg-full-at-end.txt` | 结束前的完整内核缓冲区 |
| `run.log` | 脚本的叙述与各阶段读数 |
| `ipa-watch.txt` | 关键计数的时间序列，`pm_stats` 一变就整块记下来 |
| `s{1,2,3}_*.txt` | 各阶段的子系统快照 |

## 脚本是给本机型写的

`dial-pmstats.sh` 里的路径、模块名、接口名都是 xuanyuan 的（`rmnet_skyward`、
`/vendor/lib/modules`、`/sys/class/remoteproc/remoteproc2` 等）。搬到别的机型或别的
调试对象时，**落盘那一套（第一到五节）照抄，被测那一套要改**。
