//! Cancellation-aware offline pipeline derived from Polyvoice 0.5.2.
//! Copyright (c) 2026 Evgeny Khodzitsky; MIT, see Cargo third-party notices.
//! Source cb764ff088d5c720c569d8cf12e4d6eb38002702, src/pipeline.rs and
//! src/ahc.rs. VAD/feature/embedding algorithms stay in the pinned library;
//! clustering order, centroid math, segmentation and merging are unchanged.
//! The replacement adds cancellation boundaries, not a second live pipeline.
use super::Check;
use polyvoice::utils::{cosine_similarity, l2_normalize};
use polyvoice::{
    segment_speech, DiarizationConfig, DiarizationResult, EmbeddingExtractor, Segment, SpeakerId,
    SpeakerTurn, TimeRange, VadConfig, VoiceActivityDetector,
};

pub(super) fn run<E: EmbeddingExtractor, V: VoiceActivityDetector>(
    samples: &[f32],
    extractor: &E,
    vad: &mut V,
    config: &DiarizationConfig,
    vad_config: VadConfig,
    check: &Check<'_>,
) -> Result<DiarizationResult, String> {
    check.check()?;
    let speech_regions =
        segment_speech(vad, samples, config, &vad_config).map_err(|error| error.to_string())?;

    if speech_regions.is_empty() {
        return Ok(DiarizationResult {
            segments: Vec::new(),
            turns: Vec::new(),
            num_speakers: 0,
        });
    }

    let sr = config.sample_rate.get() as f64;
    let window = config.window_samples();
    let hop = config.hop_samples();
    let mut embeddings = Vec::new();
    let mut time_ranges = Vec::new();

    for &(start, end) in &speech_regions {
        check.check()?;
        let region = &samples[start..end];

        if region.len() < window {
            let mut padded = vec![0.0f32; window];
            padded[..region.len()].copy_from_slice(region);
            let emb = extractor
                .extract(&padded, config)
                .map_err(|error| error.to_string())?;
            embeddings.push(emb);
            time_ranges.push(TimeRange {
                start: start as f64 / sr,
                end: end as f64 / sr,
            });
        } else {
            let mut offset = 0;
            while offset + window <= region.len() {
                check.check()?;
                let chunk = &region[offset..offset + window];
                let emb = extractor
                    .extract(chunk, config)
                    .map_err(|error| error.to_string())?;
                embeddings.push(emb);
                time_ranges.push(TimeRange {
                    start: (start + offset) as f64 / sr,
                    end: (start + offset + window) as f64 / sr,
                });
                offset += hop;
            }
        }
    }

    if embeddings.is_empty() {
        return Ok(DiarizationResult {
            segments: Vec::new(),
            turns: Vec::new(),
            num_speakers: 0,
        });
    }

    let labels = cluster(&embeddings, config.threshold, check)?;
    let num_speakers = labels.iter().copied().max().map_or(0, |m| m + 1);

    let mut segments: Vec<Segment> = labels
        .iter()
        .zip(time_ranges.iter())
        .map(|(&label, &time)| Segment {
            time,
            speaker: Some(SpeakerId(label as u32)),
            confidence: None,
        })
        .collect();

    segments = merge_segments(segments, config.max_gap_secs as f64);
    segments.retain(|s| s.time.duration() >= config.min_speech_secs as f64);

    let turns: Vec<SpeakerTurn> = segments
        .iter()
        .filter_map(|s| {
            s.speaker.map(|spk| SpeakerTurn {
                speaker: spk,
                time: s.time,
                text: None,
            })
        })
        .collect();

    check.check()?;
    Ok(DiarizationResult {
        segments,
        turns,
        num_speakers,
    })
}

fn merge_segments(segments: Vec<Segment>, max_gap_secs: f64) -> Vec<Segment> {
    if segments.is_empty() {
        return segments;
    }
    let mut merged = Vec::new();
    let mut current = segments[0].clone();

    for next in segments.into_iter().skip(1) {
        if current.speaker == next.speaker && next.time.start - current.time.end <= max_gap_secs {
            current.time.end = next.time.end;
        } else {
            merged.push(current);
            current = next;
        }
    }
    merged.push(current);
    merged
}

pub(super) fn cluster(
    embeddings: &[Vec<f32>],
    threshold: f32,
    check: &Check<'_>,
) -> Result<Vec<usize>, String> {
    let n = embeddings.len();
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut labels: Vec<usize> = (0..n).collect();
    let mut centroids: Vec<Vec<f32>> = embeddings.to_vec();
    let mut cluster_sizes: Vec<usize> = vec![1; n];
    let mut active: Vec<bool> = vec![true; n];

    loop {
        check.check()?;
        let mut best_sim = f32::NEG_INFINITY;
        let mut best_i = 0;
        let mut best_j = 0;

        for i in 0..n {
            check.check()?;
            if !active[i] {
                continue;
            }
            for j in (i + 1)..n {
                if !active[j] {
                    continue;
                }
                let sim = cosine_similarity(&centroids[i], &centroids[j]);
                if sim > best_sim {
                    best_sim = sim;
                    best_i = i;
                    best_j = j;
                }
            }
        }

        if best_sim < threshold {
            break;
        }

        // Merge j into i.
        let total = cluster_sizes[best_i] + cluster_sizes[best_j];
        let w_i = cluster_sizes[best_i] as f32 / total as f32;
        let w_j = cluster_sizes[best_j] as f32 / total as f32;
        let mut new_centroid = vec![0.0f32; centroids[best_i].len()];
        for (k, v) in new_centroid.iter_mut().enumerate() {
            *v = centroids[best_i][k] * w_i + centroids[best_j][k] * w_j;
        }
        l2_normalize(&mut new_centroid);

        centroids[best_i] = new_centroid;
        cluster_sizes[best_i] = total;
        active[best_j] = false;

        for label in &mut labels {
            if *label == best_j {
                *label = best_i;
            }
        }
    }

    // Make labels contiguous (0, 1, 2, ...).
    let mut label_map = std::collections::HashMap::new();
    let mut next_label = 0usize;
    for label in &mut labels {
        let entry = label_map.entry(*label).or_insert_with(|| {
            let l = next_label;
            next_label += 1;
            l
        });
        *label = *entry;
    }

    check.check()?;
    Ok(labels)
}
