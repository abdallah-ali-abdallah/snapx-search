//! Vectors are stored as 768 × float16 (1.5 KB each), kept that way in memory too, and scored as float32.

use half::f16;
use half::slice::HalfFloatSliceExt;

pub use snapx_config::embedding::DIMENSION;

/// A vector as stored: float16, little-endian.
pub fn half(vector: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vector.len() * 2);
    for value in vector {
        out.extend_from_slice(&f16::from_f32(*value).to_le_bytes());
    }
    out
}

/// The float16 rows of a block turned into float32. `half`'s slice conversion is runtime-dispatched SIMD; the
/// scalar loop it replaces cost ~90% of a meaning search's time (28,000 rows: 35 ms against 4.5 ms).
pub fn floats(halves: &[f16], out: &mut [f32]) {
    let count = halves.len().min(out.len());
    halves[..count].convert_to_f32_slice(&mut out[..count]);
}

/// `scores[r] = matrix[r] · vector` for rows of `DIMENSION` floats.
pub fn multiply(matrix: &[f32], vector: &[f32], scores: &mut [f32]) {
    for (row, score) in matrix.chunks_exact(DIMENSION).zip(scores.iter_mut()) {
        // Eight sums side by side: the compiler turns this into SIMD.
        let mut sums = [0f32; 8];
        for (a, b) in row.chunks_exact(8).zip(vector.chunks_exact(8)) {
            for lane in 0..8 {
                sums[lane] += a[lane] * b[lane];
            }
        }
        *score = sums.iter().sum();
    }
}

/// The vectors search scores, as stored (float16): half the memory of float32 (70,000 vectors: 108 MB instead of
/// 215), for a couple of milliseconds more a query.
pub struct VectorStorage {
    pub rows: usize,
    pub halves: Vec<f16>,
}

impl VectorStorage {
    pub const BLOCK_ROWS: usize = 1024;

    pub fn new(rows: usize) -> Self {
        Self { rows, halves: Vec::with_capacity(rows * DIMENSION) }
    }

    /// Cosine similarity of `query` with every row (all are L2-normalized), a block of rows at a time.
    pub fn score(&self, query: &[f32]) -> Vec<f32> {
        let rows = self.halves.len() / DIMENSION;
        let mut scores = vec![0f32; rows];
        let mut block = vec![0f32; Self::BLOCK_ROWS * DIMENSION];
        let mut row = 0;
        while row < rows {
            let count = Self::BLOCK_ROWS.min(rows - row);
            let block = &mut block[..count * DIMENSION];
            floats(&self.halves[row * DIMENSION..(row + count) * DIMENSION], block);
            multiply(block, query, &mut scores[row..row + count]);
            row += count;
        }
        scores
    }

    /// Score only selected rows. Unselected rows stay zero and must not be
    /// used for calibration or results. Contiguous runs retain the same SIMD
    /// conversion and dot-product order as `score`, including across blocks.
    pub fn score_selected(&self, query: &[f32], selected: &[bool]) -> Vec<f32> {
        let rows = self.halves.len() / DIMENSION;
        assert_eq!(selected.len(), rows);
        if selected.iter().all(|&keep| keep) {
            return self.score(query);
        }
        let mut scores = vec![0f32; rows];
        let mut block = vec![0f32; Self::BLOCK_ROWS * DIMENSION];
        let mut row = 0;
        while row < rows {
            if !selected[row] {
                row += 1;
                continue;
            }
            let start = row;
            while row < rows && selected[row] && row - start < Self::BLOCK_ROWS {
                row += 1;
            }
            let converted = &mut block[..(row - start) * DIMENSION];
            floats(&self.halves[start * DIMENSION..row * DIMENSION], converted);
            multiply(converted, query, &mut scores[start..row]);
        }
        scores
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_matches_scalar_for_every_half_value() {
        for bits in 0u16..=u16::MAX {
            let half = f16::from_bits(bits);
            let mut out = [0f32; 1];
            floats(&[half], &mut out);
            let expected = half.to_f32();
            if expected.is_nan() {
                assert!(out[0].is_nan(), "{bits:#06x}");
            } else {
                assert_eq!(out[0].to_bits(), expected.to_bits(), "{bits:#06x}");
            }
        }
    }

    #[test]
    fn floats_keeps_the_shorter_side_like_zip_did() {
        let halves = [f16::from_f32(1.0), f16::from_f32(2.0), f16::from_f32(3.0)];
        let mut out = [0f32; 2];
        floats(&halves, &mut out);
        assert_eq!(out, [1.0, 2.0]);
        let mut out = [0f32; 5];
        floats(&halves, &mut out);
        assert_eq!(&out[..3], &[1.0, 2.0, 3.0]);
        assert_eq!(&out[3..], &[0.0, 0.0]);
    }

    /// The scalar conversion the search used before: kept here as the benchmark's baseline.
    fn scalar_score(storage: &VectorStorage, query: &[f32]) -> Vec<f32> {
        let rows = storage.halves.len() / DIMENSION;
        let mut scores = vec![0f32; rows];
        let mut block = vec![0f32; VectorStorage::BLOCK_ROWS * DIMENSION];
        let mut row = 0;
        while row < rows {
            let count = VectorStorage::BLOCK_ROWS.min(rows - row);
            let block = &mut block[..count * DIMENSION];
            for (to, from) in block.iter_mut().zip(&storage.halves[row * DIMENSION..(row + count) * DIMENSION]) {
                *to = from.to_f32();
            }
            multiply(block, query, &mut scores[row..row + count]);
            row += count;
        }
        scores
    }

    #[test]
    #[ignore = "release benchmark: cargo test --release --lib vectors::tests::score_bench -- --ignored --nocapture"]
    fn score_bench() {
        use std::time::Instant;

        let rows = 28_037;
        let mut storage = VectorStorage::new(rows);
        for row in 0..rows {
            for column in 0..DIMENSION {
                let value = ((row * 31 + column * 17) % 200) as f32 / 200.0 - 0.5;
                storage.halves.push(f16::from_f32(value));
            }
        }
        let query: Vec<f32> = (0..DIMENSION).map(|index| ((index * 7) % 13) as f32 / 13.0).collect();
        let mut fast = Vec::new();
        let mut slow = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            let scores = storage.score(&query);
            fast.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = Instant::now();
            let reference = scalar_score(&storage, &query);
            slow.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(scores, reference, "the SIMD conversion must not change a score");
        }
        fast.sort_by(f64::total_cmp);
        slow.sort_by(f64::total_cmp);
        let fast = fast[fast.len() / 2];
        let slow = slow[slow.len() / 2];
        println!("score {rows} rows: {fast:.2} ms (scalar {slow:.2} ms, {:.1}x)", slow / fast);
        assert!(fast < 15.0, "score took {fast:.2} ms");
        assert!(slow / fast >= 2.5, "only {:.1}x faster", slow / fast);
    }

    #[test]
    fn halves_round_trip_and_score_across_blocks() {
        let rows = VectorStorage::BLOCK_ROWS + 37;
        let mut storage = VectorStorage::new(rows);
        let mut target = vec![0f32; DIMENSION];
        for row in 0..rows {
            let mut vector = vec![0f32; DIMENSION];
            vector[row % DIMENSION] = 1.0;
            if row == rows - 5 {
                target = vector.clone();
            }
            for pair in half(&vector).chunks_exact(2) {
                storage.halves.push(f16::from_le_bytes([pair[0], pair[1]]));
            }
        }
        let scores = storage.score(&target);
        assert_eq!(scores.len(), rows);
        assert!((scores[rows - 5] - 1.0).abs() < 0.002);
    }

    #[test]
    fn selected_scoring_preserves_selected_values_bit_for_bit() {
        let rows = VectorStorage::BLOCK_ROWS * 2 + 37;
        let mut storage = VectorStorage::new(rows);
        for row in 0..rows {
            for col in 0..DIMENSION {
                storage.halves.push(f16::from_f32(((row * 31 + col * 17) % 200) as f32 / 200.0));
            }
        }
        let query: Vec<f32> = (0..DIMENSION).map(|i| (i % 13) as f32 / 13.0).collect();
        let full = storage.score(&query);
        for selected in [vec![true; rows], vec![false; rows], (0..rows).map(|i| i % 3 != 0).collect(),
                         (0..rows).map(|i| i > 200 && i < 1900).collect()] {
            let got = storage.score_selected(&query, &selected);
            for row in 0..rows {
                assert_eq!(got[row].to_bits(), if selected[row] { full[row].to_bits() } else { 0.0f32.to_bits() });
            }
        }
    }

    #[test]
    #[ignore = "release benchmark: cargo test --release --lib vectors::tests::selective_score_bench -- --ignored --nocapture"]
    fn selective_score_bench() {
        use std::time::Instant;
        let rows = 40_000;
        let mut matrix = VectorStorage::new(rows);
        for row in 0..rows {
            for column in 0..DIMENSION {
                matrix.halves.push(f16::from_f32(((row * 31 + column * 17) % 200) as f32 / 200.0));
            }
        }
        let query: Vec<f32> = (0..DIMENSION).map(|i| (i % 13) as f32 / 13.0).collect();
        for (label, selected) in [
            ("50pct_alternating", (0..rows).map(|i| i % 2 == 0).collect::<Vec<_>>()),
            ("70pct_skipped", (0..rows).map(|i| i % 10 < 3).collect()),
            ("90pct_skipped", (0..rows).map(|i| i % 10 == 0).collect()),
            ("scale10pct_eligible1pct", (0..rows).map(|i| i < 4_000 || i % 100 == 0).collect()),
        ] {
            let baseline = matrix.score(&query);
            let selective = matrix.score_selected(&query, &selected);
            for i in 0..rows {
                if selected[i] { assert_eq!(selective[i].to_bits(), baseline[i].to_bits()); }
            }
            let mut full = Vec::new();
            let mut filtered = Vec::new();
            for i in 0..12 {
                let run = |masked: bool| {
                    let start = Instant::now();
                    let scores = if masked { matrix.score_selected(&query, &selected) } else { matrix.score(&query) };
                    std::hint::black_box(scores);
                    start.elapsed().as_secs_f64() * 1000.0
                };
                if i % 2 == 0 { full.push(run(false)); filtered.push(run(true)); }
                else { filtered.push(run(true)); full.push(run(false)); }
            }
            full.sort_by(f64::total_cmp);
            filtered.sort_by(f64::total_cmp);
            println!("{label}: rows={rows} selected={} full_p50_ms={:.3} selective_p50_ms={:.3}",
                     selected.iter().filter(|&&s| s).count(), full[full.len()/2], filtered[filtered.len()/2]);
        }
    }
}
