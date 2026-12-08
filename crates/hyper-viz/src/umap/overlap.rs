//! Local overlap refinement of a completed UMAP, prior to positioning hubs.
use crate::Vec3;

/// Fit two centers to the embedded positions of one vertex's nearest incidence
/// neighbors. Only accept two well-separated groups with support on both sides.
fn split_neighbors(row: &[usize], xy: &[Vec3]) -> Option<[Vec3; 2]> {
    if row.len() < 6 {
        return None;
    }
    let mean = row.iter().map(|&j| xy[j]).sum::<Vec3>() / row.len() as f32;
    let farthest = |from: Vec3| {
        row.iter()
            .map(|&j| xy[j])
            .max_by(|a, b| {
                (*a - from)
                    .length_squared()
                    .total_cmp(&(*b - from).length_squared())
            })
            .unwrap()
    };
    let a = farthest(mean);
    let mut centers = [a, farthest(a)];
    for _ in 0..8 {
        let mut sums = [Vec3::ZERO; 2];
        let mut counts = [0; 2];
        for &j in row {
            let group = side(xy[j], centers);
            sums[group] += xy[j];
            counts[group] += 1;
        }
        if counts.contains(&0) {
            return None;
        }
        let next = [sums[0] / counts[0] as f32, sums[1] / counts[1] as f32];
        if centers == next {
            break;
        }
        centers = next;
    }
    let mut deviation = [0.; 2];
    let mut counts = [0; 2];
    for &j in row {
        let group = side(xy[j], centers);
        deviation[group] += (xy[j] - centers[group]).length();
        counts[group] += 1;
    }
    if counts.iter().any(|&n| n < 3) {
        return None;
    }
    let spread = (deviation[0] / counts[0] as f32).max(deviation[1] / counts[1] as f32);
    ((centers[0] - centers[1]).length() > 3. * spread).then_some(centers)
}

fn side(point: Vec3, centers: [Vec3; 2]) -> usize {
    usize::from((point - centers[1]).length_squared() <= (point - centers[0]).length_squared())
}

/// A vertex at a cluster boundary can see two groups of neighbors even if its
/// incident edges consistently mix the groups. On each side at least two
/// edges and at least a third of all non-unary edges must have a two-thirds
/// majority of their other members on that side.
fn supported(
    i: usize,
    centers: [Vec3; 2],
    xy: &[Vec3],
    incident: &[usize],
    members: &[Vec<usize>],
) -> bool {
    let mut votes = [0; 2];
    let mut total = 0;
    for &e in incident {
        let peers = members[e].len() - 1;
        if peers == 0 {
            continue;
        }
        total += 1;
        let right = members[e]
            .iter()
            .filter(|&&j| j != i && side(xy[j], centers) == 1)
            .count();
        if 3 * right >= 2 * peers {
            votes[1] += 1;
        } else if 3 * (peers - right) >= 2 * peers {
            votes[0] += 1;
        }
    }
    votes.iter().all(|&v| v >= 2 && 3 * v >= total)
}

pub(super) fn refine(
    xy: &mut [Vec3],
    nearest: &[Vec<usize>],
    incident: &[Vec<usize>],
    members: &[Vec<usize>],
) {
    let splits: Vec<_> = nearest
        .iter()
        .enumerate()
        .map(|(i, row)| {
            split_neighbors(row, xy).filter(|&c| supported(i, c, xy, &incident[i], members))
        })
        .collect();

    let mut links = vec![Vec::new(); xy.len()];
    for (i, centers) in splits.iter().enumerate() {
        let Some(centers) = *centers else { continue };
        for group in 0..2 {
            // Rows are in descending Jaccard similarity. Prefer a peer with a
            // cohesive neighborhood; another bridge may hide the same side.
            let j = nearest[i]
                .iter()
                .copied()
                .filter(|&j| side(xy[j], centers) == group)
                .min_by_key(|&j| splits[j].is_some())
                .expect("accepted split has neighbors on both sides");
            links[i].push(j);
            links[j].push(i);
        }
    }

    // Relax a quadratic objective: unit penalty for leaving the fitted position
    // and weight 8 for squared distance along each selected relationship.
    let active: Vec<_> = (0..xy.len()).filter(|&i| !links[i].is_empty()).collect();
    if active.is_empty() {
        return;
    }
    let fitted = xy.to_vec();
    for _ in 0..64 {
        for &i in &active {
            let adjacent = links[i].iter().map(|&j| xy[j]).sum::<Vec3>();
            xy[i] = (fitted[i] + adjacent * 8.) / (1. + 8. * links[i].len() as f32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_boundary_without_separate_edge_support_keeps_its_positions() {
        let xy: Vec<_> = [0., -10., -11., -12., 10., 11., 12.]
            .map(|x| Vec3::new(x, 0., 0.))
            .to_vec();
        let mut nearest = vec![vec![]; xy.len()];
        nearest[0] = (1..xy.len()).collect();
        assert!(split_neighbors(&nearest[0], &xy).is_some());
        // Every incident edge contains peers from both sides in equal numbers.
        let members = vec![
            vec![0, 1, 4],
            vec![0, 2, 5],
            vec![0, 3, 6],
            vec![0, 1, 6],
            vec![0],
        ];
        let mut incident = vec![vec![]; xy.len()];
        for (e, row) in members.iter().enumerate() {
            for &j in row {
                incident[j].push(e);
            }
        }
        let mut refined = xy.clone();
        refine(&mut refined, &nearest, &incident, &members);
        assert_eq!(refined, xy);
    }
}
