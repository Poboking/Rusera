//! 注入式时钟（`ClockPort`）：UTC 毫秒时间戳 → .NET `DateTime` 本地时间快照。
//!
//! 语义锚：
//! - `Creator.Method.cs:3725-3744`：`GETTIME` → `yyyymmddhhmmssmmm`。
//! - `Creator.Method.cs:3746-3758`：`GETTIMES` → `yyyy/MM/dd HH:mm:ss`。
//! - `Creator.Method.cs:3760-3773`：`GETMILLISECOND` → `DateTime.Now.Ticks / 10000`。
//! - `Creator.Method.cs:3775-3789`：`GETSECOND` → `DateTime.Now.Ticks / 10000000`。
//! - `HostDateTime`（`rusera-vm-ports/src/host_state.rs:14-60`）：`ticks` 自
//!   0001-01-01T00:00:00（本地时间轴）起的 100ns 计数。
//!
//! 换算约定：
//! - `now_ms` 是 Unix epoch（1970-01-01T00:00:00Z）起的毫秒数；
//! - 本地时间 = UTC + 固定 `utc_offset_minutes`（默认 +480 = UTC+8；不模拟夏令时）；
//! - 算术用 `i128`，结果钳制到 .NET `DateTime` 可表示范围
//!   （0001-01-01T00:00:00.000 ～ 9999-12-31T23:59:59.999，毫秒精度）；
//! - `DateTime.Ticks` 的 100ns 余位按毫秒精度补 0（毫秒级快照，非 tick 级）。

use rusera_vm_ports::host_state::{ClockPort, HostDateTime};

/// Unix epoch（1970-01-01T00:00:00Z）对应的 `DateTime.Ticks`。
pub const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
/// 每毫秒的 100ns tick 数。
pub const TICKS_PER_MILLISECOND: i64 = 10_000;
/// 默认本地时区偏移：UTC+08:00（分钟）。
pub const DEFAULT_UTC_OFFSET_MINUTES: i32 = 480;

const MINUTE_MS: i64 = 60_000;
const MS_PER_DAY: i64 = 86_400_000;
/// `DateTime.MinValue`（0001-01-01T00:00:00）相对 Unix epoch 的毫秒偏移。
const MIN_LOCAL_MS: i64 = -62_135_596_800_000;
/// `DateTime.MaxValue` 在毫秒精度下的上限（9999-12-31T23:59:59.999）。
const MAX_LOCAL_MS: i64 = 253_402_300_799_999;

/// 可注入的宿主时钟。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostClock {
    now_ms: i64,
    utc_offset_minutes: i32,
}

impl Default for HostClock {
    fn default() -> Self {
        Self {
            now_ms: 0,
            utc_offset_minutes: DEFAULT_UTC_OFFSET_MINUTES,
        }
    }
}

impl HostClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前注入的 UTC 毫秒时间戳。
    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// 设置 UTC 毫秒时间戳（Unix epoch 起）。
    pub fn set_now(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
    }

    /// 推进时钟（毫秒，可负）；饱和加减，钳制到快照时再处理。
    pub fn advance_ms(&mut self, delta_ms: i64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
    }

    /// 当前本地时区偏移（分钟，正值 = UTC 以东）。
    pub fn utc_offset_minutes(&self) -> i32 {
        self.utc_offset_minutes
    }

    /// 设置固定本地时区偏移（分钟）；默认 +480（UTC+8）。
    pub fn set_utc_offset_minutes(&mut self, minutes: i32) {
        self.utc_offset_minutes = minutes;
    }

    /// 生成当前本地时间的 `HostDateTime` 快照。
    pub fn snapshot(&self) -> HostDateTime {
        let raw = self.now_ms as i128 + self.utc_offset_minutes as i128 * MINUTE_MS as i128;
        let local_ms = raw.clamp(MIN_LOCAL_MS as i128, MAX_LOCAL_MS as i128) as i64;
        let days = local_ms.div_euclid(MS_PER_DAY);
        let ms_of_day = local_ms.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let hour = (ms_of_day / 3_600_000) as u32;
        let minute = (ms_of_day / 60_000 % 60) as u32;
        let second = (ms_of_day / 1_000 % 60) as u32;
        let millisecond = (ms_of_day % 1_000) as u32;
        let ticks = UNIX_EPOCH_TICKS + local_ms * TICKS_PER_MILLISECOND;
        HostDateTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
            millisecond,
            ticks,
        }
    }
}

impl ClockPort for HostClock {
    fn now_local(&mut self) -> HostDateTime {
        self.snapshot()
    }
}

/// Howard Hinnant 的 `civil_from_days`：Unix epoch 日序 → 公历 (year, month, day)。
fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_default_offset_is_utc_plus_8() {
        let mut clock = HostClock::default();
        let now = clock.now_local();
        assert_eq!(
            now,
            HostDateTime {
                year: 1970,
                month: 1,
                day: 1,
                hour: 8,
                minute: 0,
                second: 0,
                millisecond: 0,
                // DateTime.Ticks 按本地墙钟计：1970-01-01 08:00（UTC+8）= 纪元 + 8h。
                ticks: 621_356_256_000_000_000,
            }
        );
        assert_eq!(now.compact(), 19_700_101_080_000_000);
        assert_eq!(now.formatted().to_string(), "1970/01/01 08:00:00");
        assert_eq!(now.elapsed_millis(), 62_135_625_600_000);
        assert_eq!(now.elapsed_seconds(), 62_135_625_600);
    }

    #[test]
    fn leap_day_timestamp_matches_utc_and_offsets() {
        // 2024-02-29T12:34:56.789Z
        let instant = 1_709_164_800_000i64 + 45_296_789;
        let mut clock = HostClock::default();
        clock.set_utc_offset_minutes(0);
        clock.set_now(instant);
        let now = clock.now_local();
        assert_eq!((now.year, now.month, now.day), (2024, 2, 29));
        assert_eq!(
            (now.hour, now.minute, now.second, now.millisecond),
            (12, 34, 56, 789)
        );
        assert_eq!(now.compact(), 20_240_229_123_456_789);
        assert_eq!(now.formatted().to_string(), "2024/02/29 12:34:56");
        assert_eq!(
            now.ticks,
            UNIX_EPOCH_TICKS + instant * TICKS_PER_MILLISECOND
        );

        clock.set_utc_offset_minutes(-300); // UTC-5
        let west = clock.now_local();
        assert_eq!((west.year, west.month, west.day), (2024, 2, 29));
        assert_eq!(
            (west.hour, west.minute, west.second, west.millisecond),
            (7, 34, 56, 789)
        );
        assert_eq!(
            west.ticks,
            UNIX_EPOCH_TICKS + (instant + (-300 * MINUTE_MS)) * TICKS_PER_MILLISECOND
        );
    }

    #[test]
    fn advance_and_offset_cross_day_boundary() {
        let mut clock = HostClock::default();
        clock.set_utc_offset_minutes(540); // UTC+9
        clock.set_now(1_709_164_800_000); // 2024-02-29T00:00:00Z
        let now = clock.now_local();
        assert_eq!(now.formatted().to_string(), "2024/02/29 09:00:00");
        clock.advance_ms(1_001);
        let later = clock.now_local();
        assert_eq!(
            (later.hour, later.minute, later.second, later.millisecond),
            (9, 0, 1, 1)
        );
        assert_eq!(later.ticks - now.ticks, 1_001 * TICKS_PER_MILLISECOND);

        let mut west = HostClock::default();
        west.set_utc_offset_minutes(-300);
        west.set_now(1_709_164_800_000);
        let crossed = west.now_local();
        assert_eq!((crossed.year, crossed.month, crossed.day), (2024, 2, 28));
        assert_eq!(crossed.formatted().to_string(), "2024/02/28 19:00:00");
    }

    #[test]
    fn leap_year_rules_hold() {
        // 2000-02-29T00:00:00Z（能被 400 整除 → 闰年）
        let mut clock = HostClock::default();
        clock.set_utc_offset_minutes(0);
        clock.set_now(951_782_400_000);
        let leap = clock.now_local();
        assert_eq!(leap.formatted().to_string(), "2000/02/29 00:00:00");

        // 1900-03-01T00:00:00Z（1900 不是闰年）
        clock.set_now(-2_203_891_200_000);
        let non_leap = clock.now_local();
        assert_eq!(non_leap.formatted().to_string(), "1900/03/01 00:00:00");
    }

    #[test]
    fn snapshot_clamps_to_dotnet_datetime_range() {
        let mut clock = HostClock::default();
        clock.set_utc_offset_minutes(0);
        clock.set_now(i64::MIN);
        let low = clock.now_local();
        assert_eq!((low.year, low.month, low.day), (1, 1, 1));
        assert_eq!(
            (low.hour, low.minute, low.second, low.millisecond),
            (0, 0, 0, 0)
        );
        assert_eq!(low.ticks, 0);
        assert_eq!(low.formatted().to_string(), "0001/01/01 00:00:00");

        clock.set_now(i64::MAX);
        let high = clock.now_local();
        assert_eq!((high.year, high.month, high.day), (9999, 12, 31));
        assert_eq!(
            (high.hour, high.minute, high.second, high.millisecond),
            (23, 59, 59, 999)
        );
        assert_eq!(high.ticks, 3_155_378_975_999_990_000);
        assert_eq!(high.formatted().to_string(), "9999/12/31 23:59:59");
        assert_eq!(high.compact(), 99_991_231_235_959_999);
    }
}
