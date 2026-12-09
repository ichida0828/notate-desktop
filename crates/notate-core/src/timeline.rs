//! 2 本の録音の時刻を揃える。
//!
//! マイクは音が途切れずに届くが、PC の音（ループバック）は PC から音が出ていない間はデータが来ない。
//! そのままつなぐと 2 本の長さがずれるので、録音開始からの経過時間に合わせて無音を詰める。

use crate::wav::SAMPLE_RATE;

/// 1 本ぶんの「ここまで書いた標本数」を、経過時間と突き合わせる時計
#[derive(Debug, Clone)]
pub struct TrackClock {
    written: u64,
    /// これ以上ずれたら無音を詰める（秒）
    tolerance: f64,
    /// 音が来ない間、実時間よりこれだけ遅れた位置までを埋める（秒）。あとから来る音を正確な位置に置くため
    hold_back: f64,
}

impl Default for TrackClock {
    fn default() -> Self {
        TrackClock { written: 0, tolerance: 0.1, hold_back: 0.3 }
    }
}

impl TrackClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    /// 音が `n` 標本届いた（届いた時点の経過時間が `elapsed` 秒）。
    /// 先に詰めるべき無音の標本数を返す。返した数と `n` は書いたものとして数える。
    pub fn before_data(&mut self, elapsed: f64, n: usize) -> usize {
        let start = (elapsed * SAMPLE_RATE as f64) as i64 - n as i64;
        let gap = start - self.written as i64;
        let pad = if gap as f64 > self.tolerance * SAMPLE_RATE as f64 { gap as usize } else { 0 };
        self.written += pad as u64 + n as u64;
        pad
    }

    /// 音が来ていない（`elapsed` 秒の時点）。長く空いたら詰める無音の標本数を返す。
    pub fn idle(&mut self, elapsed: f64) -> usize {
        let target = ((elapsed - self.hold_back) * SAMPLE_RATE as f64) as i64;
        let gap = target - self.written as i64;
        if gap as f64 > self.tolerance * SAMPLE_RATE as f64 {
            self.written += gap as u64;
            gap as usize
        } else {
            0
        }
    }

    /// 録音の終わり（総経過 `elapsed` 秒）。長さをそろえるために足りない分を返す。
    pub fn finish(&mut self, elapsed: f64) -> usize {
        let target = (elapsed * SAMPLE_RATE as f64) as i64;
        let gap = target - self.written as i64;
        if gap > 0 {
            self.written += gap as u64;
            gap as usize
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: f64 = SAMPLE_RATE as f64;

    #[test]
    fn 途切れない音には無音を詰めない() {
        let mut c = TrackClock::new();
        // 20ms ごとに 320 標本
        for i in 1..=100 {
            let pad = c.before_data(i as f64 * 0.02, 320);
            assert_eq!(pad, 0, "{i} 回目");
        }
        assert_eq!(c.written(), 32_000);
    }

    #[test]
    fn 音が来ない間は遅れて埋め_再開時に位置が合う() {
        let mut c = TrackClock::new();
        // 0〜1 秒は音あり
        c.before_data(1.0, 16_000);
        // 1〜5 秒は音なし。50ms ごとに確認
        let mut padded = 0usize;
        for i in 1..=80 {
            padded += c.idle(1.0 + i as f64 * 0.05);
        }
        // 5 秒時点で、実時間より hold_back(0.3 秒) 遅れた位置まで埋まっている
        assert!((c.written() as f64 - 4.7 * R).abs() < 0.1 * R, "{}", c.written());
        assert_eq!(padded as u64, c.written() - 16_000);
        // 5.0 秒に、直前 100ms ぶん（1600 標本）の音が届いた → 4.9 秒から始まる位置に置かれる
        let pad = c.before_data(5.0, 1_600);
        assert_eq!(c.written(), (5.0 * R) as u64);
        assert!(pad > 0);
    }

    #[test]
    fn 終了時に総経過時間まで長さをそろえる() {
        let mut c = TrackClock::new();
        c.before_data(0.5, 8_000);
        let pad = c.finish(10.0);
        assert_eq!(c.written(), 160_000);
        assert_eq!(pad, 152_000);
        // 既に超えていたら何も足さない
        assert_eq!(c.finish(9.0), 0);
    }

    #[test]
    fn 小さな遅れは許容して詰めない() {
        let mut c = TrackClock::new();
        c.before_data(0.5, 8_000); // 0.5 秒ちょうど
        // 次の音が 0.05 秒遅れて届いた（許容 0.1 秒以内）
        assert_eq!(c.before_data(0.5 + 0.02 + 0.05, 320), 0);
    }
}
