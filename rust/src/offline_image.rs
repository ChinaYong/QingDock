//! Shared local result for a deliberately activated, host-verified native image.
//! Caller owns source identity, authorization, cancellation and publication.
//! This leaf accepts no path, URL, provider, clipboard or external wire value.

use crate::anywhere_wic::{self, MediaError, NormalizedPng};

pub(crate) const ACTION_ID: &str = "qingdock.offline-image.inspect";
pub(crate) const ACTION_LABEL: &str = "尝试离线检查图片…";
pub(crate) const ACTION_RANK: i32 = 104;

// The worker returns only finite aggregates; no raster or identifier escapes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImageSummary {
    width: u32,
    height: u32,
    count: usize,
    non_opaque: usize,
    average_rgb: Option<[u8; 3]>,
}

impl ImageSummary {
    pub(crate) fn report(&self) -> String {
        let method = if (self.count as u64) == u64::from(self.width) * u64::from(self.height) {
            "统计"
        } else {
            "抽样"
        };
        let color = self.average_rgb.map_or_else(
            || "所取像素均透明，未得到可见颜色".into(),
            |[r, g, b]| format!("可见平均色 #{r:02X}{g:02X}{b:02X}（按不透明度加权）"),
        );
        let transparency = if self.average_rgb.is_some() && self.non_opaque != 0 {
            " · 含透明像素"
        } else {
            ""
        };
        format!(
            "图片 {}×{} · {method} {} 个像素 · {color}{transparency} · 仅本地",
            self.width, self.height, self.count
        )
    }
}

/// Run on an existing authorized worker. Use only the host's sealed PNG,
/// never a file/clipboard locator or a metadata-only external Image descriptor.
pub(crate) fn analyze(image: &NormalizedPng) -> Result<ImageSummary, MediaError> {
    let (metadata, samples) = anywhere_wic::sample_normalized_bgra(image)?;
    Ok(summarize(metadata.width(), metadata.height(), &samples))
}

fn summarize(width: u32, height: u32, samples: &[[u8; 4]]) -> ImageSummary {
    let mut non_opaque = 0;
    let mut weight = 0u64;
    let mut sum_rgb = [0u64; 3];
    for &[b, g, r, a] in samples {
        if a != 255 {
            non_opaque += 1;
        }
        let w = u64::from(a);
        weight += w;
        for (sum, channel) in sum_rgb.iter_mut().zip([r, g, b]) {
            *sum += u64::from(channel) * w;
        }
    }
    let average_rgb = (weight != 0).then(|| sum_rgb.map(|sum| ((sum + weight / 2) / weight) as u8));
    ImageSummary {
        width,
        height,
        count: samples.len(),
        non_opaque,
        average_rgb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_report_ignores_hidden_rgb_and_distinguishes_samples_from_a_full_count() {
        let result = summarize(1920, 1080, &[[9, 8, 7, 200], [255, 0, 255, 0]]);
        assert_eq!(result.average_rgb, Some([7, 8, 9]));
        let report = result.report();
        assert!(
            report.contains("抽样 2 个像素")
                && report.contains("#070809")
                && report.contains("仅本地")
        );
        let clear = summarize(1, 1, &[[0, 0, 255, 0]]);
        assert_eq!(clear.average_rgb, None);
        assert!(clear.report().contains("未得到可见颜色"));
    }

    #[test]
    fn real_images_with_the_same_dimensions_produce_distinct_reports() {
        let png = anywhere_wic::normalize_png(anywhere_wic::PNG_FIXTURE.to_vec()).unwrap();
        let summary = analyze(&png).unwrap();
        assert_eq!(
            (
                summary.width,
                summary.height,
                summary.count,
                summary.non_opaque
            ),
            (2, 1, 2, 1)
        );
        assert_eq!(summary.average_rgb, Some([192, 141, 158]));
        assert!(summary.report().contains("统计 2 个像素"));
        // Same dimensions and final format as the reference, different BGRA.
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&[9, 8, 7, 0, 19, 18, 17, 0]);
        let alternate = anywhere_wic::normalize_plain_dib(dib).unwrap();
        assert_eq!(alternate.metadata(), png.metadata());
        let different = analyze(&alternate).unwrap();
        assert_eq!(different.average_rgb, Some([12, 13, 14]));
        assert_ne!(summary.report(), different.report());
    }
}
