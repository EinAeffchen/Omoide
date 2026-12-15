//! Pure viewer/time validation shared with the browser components.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub zoom: f64,
    pub x: f64,
    pub y: f64,
}
impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            x: 0.0,
            y: 0.0,
        }
    }
}
impl View {
    pub fn zoom_at(&mut self, factor: f64, x: f64, y: f64) {
        let next = (self.zoom * factor).clamp(1.0, 10.0);
        if next == 1.0 {
            *self = Self::default();
        } else {
            self.x = x - (x - self.x) * next / self.zoom;
            self.y = y - (y - self.y) * next / self.zoom;
            self.zoom = next;
        }
    }
}
pub fn parse_time(value: &str) -> Option<f64> {
    let value = value.trim();
    let seconds = if let Some((m, s)) = value.split_once(':') {
        if m.is_empty()
            || !m.bytes().all(|b| b.is_ascii_digit())
            || s.is_empty()
            || s.len() > 2
            || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let remainder = s.parse::<u32>().ok()?;
        if remainder >= 60 {
            return None;
        }
        m.parse::<f64>().ok()? * 60.0 + remainder as f64
    } else {
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return None;
        }
        value.parse::<f64>().ok()?
    };
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}
pub fn scene_range(start: &str, end: &str, duration: f64) -> Result<(f64, Option<f64>), String> {
    let start = parse_time(start).ok_or(crate::i18n::text(
        "Invalid start time. Use M:SS or seconds.",
    ))?;
    if start >= duration {
        return Err(crate::i18n::text("Start time must be before the end of the video.").into());
    }
    let end = if end.trim().is_empty() {
        None
    } else {
        Some(parse_time(end).ok_or(crate::i18n::text("Invalid end time. Use M:SS or seconds."))?)
    };
    if end.is_some_and(|end| end <= start || end > duration) {
        return Err(
            crate::i18n::text("End time must be after start time and within the video.").into(),
        );
    }
    Ok((start, end))
}
pub fn time_label(value: f64) -> String {
    let s = if value.is_finite() {
        value.max(0.0).floor() as u64
    } else {
        0
    };
    format!("{}:{:02}", s / 60, s % 60)
}
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub url: String,
}
#[cfg(any(target_arch = "wasm32", test))]
pub fn parse_vtt(text: &str) -> Vec<Cue> {
    fn stamp(s: &str) -> Option<f64> {
        let parts = s
            .trim()
            .split(':')
            .map(str::parse::<f64>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        match parts.as_slice() {
            [h, m, s] => Some(h * 3600.0 + m * 60.0 + s),
            [m, s] => Some(m * 60.0 + s),
            _ => None,
        }
    }
    let mut cues = vec![];
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if let Some((start, end)) = line.split_once(" --> ") {
            let end = end.split_whitespace().next().unwrap_or("");
            if let (Some(start), Some(end), Some(url)) = (stamp(start), stamp(end), lines.next())
                && start.is_finite()
                && end.is_finite()
                && end > start
                && url.starts_with("/thumbnails/")
            {
                cues.push(Cue {
                    start,
                    end,
                    url: url.trim().into(),
                });
            }
        }
    }
    cues
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scene_times_reject_invalid_and_out_of_duration_ranges() {
        assert_eq!(parse_time("1:30"), Some(90.0));
        assert_eq!(parse_time("1:60"), None);
        assert_eq!(parse_time("NaN"), None);
        assert!(scene_range("90", "", 90.0).is_err());
        assert!(scene_range("5", "4", 90.0).is_err());
        assert_eq!(scene_range("0.5", "1:30", 90.0), Ok((0.5, Some(90.0))));
    }
    #[test]
    fn zoom_is_clamped_and_returns_to_center() {
        let mut v = View::default();
        v.zoom_at(2.0, 100.0, 50.0);
        assert_eq!(
            v,
            View {
                zoom: 2.0,
                x: -100.0,
                y: -50.0
            }
        );
        v.zoom_at(100.0, 0.0, 0.0);
        assert_eq!(v.zoom, 10.0);
        v.zoom_at(0.01, 0.0, 0.0);
        assert_eq!(v, View::default());
    }
    #[test]
    fn vtt_accepts_crlf_and_rejects_external_preview_urls() {
        let cues = parse_vtt(
            "WEBVTT\r\n\r\n1\r\n00:00:01.000 --> 00:00:02.500\r\n/thumbnails/0/scene.jpg\r\n\r\n00:00:03.000 --> 00:00:04.000\r\nhttps://elsewhere/x.jpg\r\n",
        );
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].end, 2.5);
    }
}
