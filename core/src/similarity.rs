//! Similarity helpers used by search ranking.

/// Missing or invalid embeddings have no similarity for ranking.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    checked_cosine(a, b).unwrap_or(0.0)
}

/// A degenerate embedding must not take a slot in the nearest-neighbour list.
pub(crate) fn distance(a: &[f32], b: &[f32]) -> Option<f32> {
    checked_cosine(a, b).map(|similarity| 1.0 - similarity)
}

fn checked_cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    cosine_with_norms(a, norm(a), b, norm(b))
}

/// For scans that keep the norms: only the dot product is left per pair.
pub(crate) fn distance_with_norms(a: &[f32], na: f32, b: &[f32], nb: f32) -> Option<f32> {
    cosine_with_norms(a, na, b, nb).map(|similarity| 1.0 - similarity)
}

pub(crate) fn norm(v: &[f32]) -> f32 {
    dot(v, v).sqrt()
}

fn cosine_with_norms(a: &[f32], na: f32, b: &[f32], nb: f32) -> Option<f32> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let similarity = dot(a, b) / (na * nb);
    similarity.is_finite().then_some(similarity)
}

/// Independent accumulators let the compiler vectorize a full scan without
/// relaxed floating-point rules.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let (left, tail_a) = a.as_chunks::<8>();
    let (right, tail_b) = b.as_chunks::<8>();
    for (x, y) in left.iter().zip(right) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    for (x, y) in tail_a.iter().zip(tail_b) {
        lanes[0] += x * y;
    }
    lanes.iter().sum()
}

/// Partition once and sort only the requested prefix. Break ties before the
/// partition too, so identical vectors at the cutoff always give the same ids.
pub(crate) fn keep_nearest<T: Ord>(scores: &mut Vec<(T, f32)>, k: usize) {
    let order = |a: &(T, f32), b: &(T, f32)| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0));
    if scores.len() > k {
        scores.select_nth_unstable_by(k, order);
        scores.truncate(k);
    }
    scores.sort_unstable_by(order);
}

#[cfg(test)]
mod tests {
    use super::{cosine, distance, keep_nearest};

    #[test]
    fn cosine_basic() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!((cosine(&[1.0, 0.0], &[0.0, 1.0])).abs() < 1e-6);
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
    }

    #[test]
    fn distance_agrees_with_scalar_cosine_at_any_length() {
        for len in [1usize, 7, 8, 19, 768] {
            let a: Vec<f32> = (0..len).map(|i| (i as f32 * 0.7).sin() + 0.1).collect();
            let b: Vec<f32> = (0..len).map(|i| (i as f32 * 1.3).cos() + 0.2).collect();
            let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>();
            let expected = 1.0 - dot(&a, &b) / (dot(&a, &a) * dot(&b, &b)).sqrt();
            assert!((distance(&a, &b).unwrap() - expected).abs() < 1e-5, "{len}");
        }
        assert_eq!(distance(&[0.0; 8], &[1.0; 8]), None);
        assert_eq!(distance(&[1.0; 9], &[1.0; 8]), None);
        assert_eq!(distance(&[f32::NAN], &[1.0]), None);
    }

    #[test]
    fn tied_distances_have_the_same_order_at_the_cutoff() {
        let mut scores = vec![(3, 0.5), (2, 0.5), (4, 0.1), (1, 0.5)];
        keep_nearest(&mut scores, 2);
        assert_eq!(scores, [(4, 0.1), (1, 0.5)]);
        keep_nearest(&mut scores, 0);
        assert!(scores.is_empty());
    }
}
