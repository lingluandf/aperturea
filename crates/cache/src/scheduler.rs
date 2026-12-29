//! Directional prefetch & radial thumbnail index calculators.

/// Computes prioritized neighbor indices biased in the active scroll direction.
/// Forward (`direction >= 0`): `[i+1, i+2, ..., i+ahead, i-1, ..., i-behind]` (wrapping modulo `total`).
/// Backward (`direction < 0`): `[i-1, i-2, ..., i-ahead, i+1, ..., i+behind]`.
pub fn compute_directional_prefetch_indices(
    current: usize,
    direction: isize,
    total: usize,
    ahead: usize,
    behind: usize,
) -> Vec<usize> {
    if total <= 1 {
        return Vec::new();
    }
    let dir: isize = if direction >= 0 { 1 } else { -1 };
    let mut out = Vec::with_capacity(ahead + behind);
    let mut push_unique = |idx: usize| {
        if idx != current && !out.contains(&idx) {
            out.push(idx);
        }
    };

    for step in 1..=ahead {
        let idx = ((current as isize + dir * step as isize).rem_euclid(total as isize)) as usize;
        push_unique(idx);
    }
    for step in 1..=behind {
        let idx = ((current as isize - dir * step as isize).rem_euclid(total as isize)) as usize;
        push_unique(idx);
    }
    out
}

/// Computes indices biased in the active scroll direction for rapid thumbnail pre-warming
/// (`+1, +2, ..., +ahead, -1, ..., -behind` without wrapping past album ends unless needed)
/// so thumbnails are already decoded in RAM ahead of a held arrow key.
pub fn compute_directional_thumbnail_indices(
    current: usize,
    direction: isize,
    total: usize,
    ahead: usize,
    behind: usize,
) -> Vec<usize> {
    compute_directional_prefetch_indices(current, direction, total, ahead, behind)
}

/// Computes indices radiating outward from `current` (`current, +1, -1, +2, -2, ...`)
/// so the filmstrip fills immediately around the visible viewport first.
pub fn compute_radial_thumbnail_indices(
    current: usize,
    total: usize,
    max_count: usize,
) -> Vec<usize> {
    if total == 0 || max_count == 0 {
        return Vec::new();
    }
    let limit = total.min(max_count);
    let mut out = Vec::with_capacity(limit);
    out.push(current.min(total - 1));
    let mut radius = 1usize;
    while out.len() < limit && radius < total {
        if current + radius < total {
            out.push(current + radius);
        }
        if out.len() < limit && current >= radius {
            out.push(current - radius);
        }
        radius += 1;
    }
    out
}
