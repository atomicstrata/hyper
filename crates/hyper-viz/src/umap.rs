//! Two- and three-dimensional UMAP on binary vertex-by-hyperedge incidence vectors.
mod overlap;

use crate::{HypergraphScene, NodeRole, Vec3};
use rand::{Rng, SeedableRng, rngs::StdRng};
use std::collections::{BTreeMap, HashMap};
use std::f32::consts::TAU;

const NEIGHBORS: usize = 15;
const EPOCHS: usize = 200;

/// Dimensions optimized by the membership UMAP fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UmapDimensions {
    Two,
    Three,
}

/// Fit a fixed-seed UMAP in the XY plane. Returns one position per scene node.
pub fn umap_positions(scene: &HypergraphScene) -> Vec<Vec3> {
    umap_positions_with_dimensions(scene, UmapDimensions::Two)
}

/// Fit a UMAP using all requested spatial dimensions. Returns one position per scene node.
/// Neighbors use Jaccard distance on membership sets. Disjoint sets have no
/// fuzzy edge. A local refinement draws vertices with two supported groups
/// toward a representative of each group. Vertices without neighbors appear on an outer ring and
/// bipartite hubs at the mean of their distinct members (empty hubs at origin).
pub fn umap_positions_with_dimensions(
    scene: &HypergraphScene,
    dimensions: UmapDimensions,
) -> Vec<Vec3> {
    let mut memberships = vec![Vec::new(); scene.node_count()];
    let mut members = Vec::with_capacity(scene.hyperedge_count());
    for (edge, he) in scene.hyperedges.iter().enumerate() {
        let mut row = he.member_indices.clone();
        row.retain(|&i| {
            scene
                .nodes
                .get(i)
                .is_some_and(|n| n.role == NodeRole::Vertex)
        });
        row.sort_unstable();
        row.dedup();
        for &i in &row {
            memberships[i].push(edge);
        }
        members.push(row);
    }

    let mut graph = BTreeMap::new();
    let mut nearest = vec![Vec::new(); scene.node_count()];
    let mut embedded = Vec::new();
    let mut isolated = Vec::new();
    for (i, node) in scene.nodes.iter().enumerate() {
        if node.role != NodeRole::Vertex {
            continue;
        }
        // Only intersecting rows can have distance < 1. Accumulate one
        // vertex's candidates at a time, even for high-arity hyperedges.
        let mut overlap = HashMap::<usize, usize>::new();
        for &edge in &memberships[i] {
            for &j in &members[edge] {
                if i != j {
                    *overlap.entry(j).or_default() += 1;
                }
            }
        }
        if overlap.is_empty() {
            isolated.push(i);
            continue;
        }
        embedded.push(i);
        let mut neighbors: Vec<_> = overlap
            .into_iter()
            .map(|(j, shared)| {
                let union = memberships[i].len() + memberships[j].len() - shared;
                (j, 1. - shared as f32 / union as f32)
            })
            .collect();
        let order = |a: &(usize, f32), b: &(usize, f32)| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0));
        if neighbors.len() > NEIGHBORS {
            neighbors.select_nth_unstable_by(NEIGHBORS, order);
            neighbors.truncate(NEIGHBORS);
        }
        neighbors.sort_unstable_by(order);
        let rho = neighbors
            .iter()
            .map(|n| n.1)
            .find(|&d| d > 0.)
            .unwrap_or(0.);
        let sigma = bandwidth(&neighbors, rho);
        nearest[i] = neighbors.iter().map(|&(j, _)| j).collect();
        for (j, distance) in neighbors {
            let weight = (-(distance - rho).max(0.) / sigma).exp();
            // Fuzzy union of the two directed membership strengths.
            let union = graph.entry((i.min(j), i.max(j))).or_insert(0.);
            *union += weight * (1. - *union);
        }
    }

    let mut positions = vec![Vec3::ZERO; scene.node_count()];
    optimize(&mut positions, &embedded, graph, dimensions);
    overlap::refine(&mut positions, &nearest, &memberships, &members);
    let center =
        embedded.iter().map(|&i| positions[i]).sum::<Vec3>() / embedded.len().max(1) as f32;
    let mut radius: f32 = 0.;
    for &i in &embedded {
        positions[i] = (positions[i] - center) * 16.;
        radius = radius.max(positions[i].length());
    }
    let count = isolated.len() as f32;
    let ring = (radius + 32.).max(count * 12. / TAU);
    for (k, i) in isolated.into_iter().enumerate() {
        if count > 1. || !embedded.is_empty() {
            let angle = TAU * k as f32 / count;
            positions[i] = Vec3::new(ring * angle.cos(), ring * angle.sin(), 0.);
        }
    }
    for (he, row) in scene.hyperedges.iter().zip(members) {
        if let Some(hub) = he.hub_index.filter(|&i| i < positions.len()) {
            positions[hub] =
                row.iter().map(|&i| positions[i]).sum::<Vec3>() / row.len().max(1) as f32;
        }
    }
    positions
}

// Solve sum(exp(-max(0, d-rho)/sigma)) = log2(k) for the local scale.
// Distances are in [0, 1]. The floor covers coincident and equidistant rows.
fn bandwidth(neighbors: &[(usize, f32)], rho: f32) -> f32 {
    let target = (neighbors.len() as f32).log2();
    let (mut low, mut high) = (1e-5, 16.);
    for _ in 0..24 {
        let mid = (low + high) * 0.5;
        let sum: f32 = neighbors
            .iter()
            .map(|&(_, d)| (-(d - rho).max(0.) / mid).exp())
            .sum();
        if sum > target {
            high = mid;
        } else {
            low = mid;
        }
    }
    high
}

fn optimize(
    positions: &mut [Vec3],
    vertices: &[usize],
    graph: BTreeMap<(usize, usize), f32>,
    dimensions: UmapDimensions,
) {
    let mut rng = StdRng::seed_from_u64(42);
    for &i in vertices {
        let x = rng.gen_range(-10.0..10.);
        let y = rng.gen_range(-10.0..10.);
        let z = match dimensions {
            UmapDimensions::Two => 0.,
            UmapDimensions::Three => rng.gen_range(-10.0..10.),
        };
        positions[i] = Vec3::new(x, y, z);
    }
    // UMAP's low-dimensional membership curve for min_dist=0.1, spread=1.
    const A: f32 = 1.5769435;
    const B: f32 = 0.8950609;
    let edges: Vec<_> = graph
        .into_iter()
        .filter(|(_, w)| *w >= 1. / EPOCHS as f32)
        .collect();
    for epoch in 0..EPOCHS {
        let rate = 1. - epoch as f32 / EPOCHS as f32;
        for &((a, b), weight) in &edges {
            if rng.gen_range(0.0..1.) >= weight {
                continue;
            }
            let delta = positions[a] - positions[b];
            let d2 = delta.length_squared().max(1e-8);
            let gradient = -2. * A * B * d2.powf(B - 1.) / (1. + A * d2.powf(B));
            let update = clipped(delta * gradient) * rate;
            positions[a] += update;
            positions[b] -= update;
            let source = if rng.gen_bool(0.5) { a } else { b };
            for _ in 0..5 {
                let negative = vertices[rng.gen_range(0..vertices.len())];
                if source == negative {
                    continue;
                }
                let diff = positions[source] - positions[negative];
                let d2 = diff.length_squared();
                let gradient = 2. * B / ((0.001 + d2) * (1. + A * d2.powf(B)));
                positions[source] += clipped(diff * gradient) * rate;
            }
        }
    }
}

fn clipped(v: Vec3) -> Vec3 {
    Vec3::new(v.x.clamp(-4., 4.), v.y.clamp(-4., 4.), v.z.clamp(-4., 4.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Hypergraph, Projection};

    #[test]
    fn groups_by_incidence_across_render_projections() {
        let graph = Hypergraph::new()
            .vertex("a", "", "")
            .vertex("b", "", "")
            .vertex("c", "", "")
            .vertex("d", "", "")
            .vertex("e", "", "")
            .vertex("f", "", "")
            .vertex("alone", "", "")
            .hyperedge("abc", ["a", "b", "c", "c"], "")
            .hyperedge("def", ["d", "e", "f"], "");
        let scene = graph.project(Projection::Bipartite);
        let p = umap_positions(&scene);
        assert_eq!(p, umap_positions(&scene));
        assert_eq!(p.len(), scene.node_count());
        assert!(p.iter().all(|v| v.z == 0. && v.length().is_finite()));
        for projection in [Projection::StarCentroid, Projection::CliqueExpansion] {
            assert_eq!(p[..7], umap_positions(&graph.project(projection)));
        }
        assert_eq!(p[7], (p[0] + p[1] + p[2]) / 3.);
        assert_eq!(p[8], (p[3] + p[4] + p[5]) / 3.);
        assert!((p[0] - p[1]).length() < (p[0] - p[3]).length());
        assert!(p[..6].iter().all(|v| v.length() < p[6].length()));
    }

    #[test]
    fn spatial_fit_optimizes_depth_and_centers_hubs_in_three_dimensions() {
        let scene = Hypergraph::new()
            .vertex("a", "", "")
            .vertex("b", "", "")
            .vertex("c", "", "")
            .vertex("d", "", "")
            .hyperedge("abc", ["a", "b", "c"], "")
            .hyperedge("bcd", ["b", "c", "d"], "")
            .project(Projection::Bipartite);
        let p = umap_positions_with_dimensions(&scene, UmapDimensions::Three);
        assert_eq!(
            p,
            umap_positions_with_dimensions(&scene, UmapDimensions::Three)
        );
        assert!(p.iter().all(|v| v.length().is_finite()));
        assert!(p[..4].iter().any(|v| v.z.abs() > 0.01));
        assert_eq!(p[4], (p[0] + p[1] + p[2]) / 3.);
        assert_eq!(p[5], (p[1] + p[2] + p[3]) / 3.);

        // An attractive edge must update Z beyond its seeded starting value.
        let mut seeded = [Vec3::ZERO; 2];
        let mut fitted = seeded;
        optimize(&mut seeded, &[0, 1], BTreeMap::new(), UmapDimensions::Three);
        optimize(
            &mut fitted,
            &[0, 1],
            BTreeMap::from([((0, 1), 1.)]),
            UmapDimensions::Three,
        );
        assert_ne!(seeded[0].z, fitted[0].z);
    }

    #[test]
    fn overlapping_memberships_appear_on_both_sides_of_a_bridge() {
        use rand::seq::SliceRandom;
        let mut rng = StdRng::seed_from_u64(1024);
        // Four groups arranged in a cycle, with four shared vertices per adjacent pair.
        // Only hyperedge incidences are passed to the fit; masks are for scoring.
        let mut masks = Vec::new();
        for g in 0..4 {
            masks.extend(std::iter::repeat_n(1u8 << g, 36));
            masks.extend(std::iter::repeat_n(1 << g | 1 << ((g + 1) % 4), 4));
        }
        masks.shuffle(&mut rng);
        let mut graph = Hypergraph::new();
        for i in 0..masks.len() {
            graph = graph.vertex(i.to_string(), "", "");
        }
        for e in 0..480 {
            let members: Vec<_> = (0..masks.len())
                .filter(|&i| masks[i] & (1 << (e % 4)) != 0)
                .collect();
            let size = rng.gen_range(3..=9);
            let sample = members
                .choose_multiple(&mut rng, size)
                .map(usize::to_string);
            graph = graph.hyperedge(format!("e{e}"), sample, "");
        }
        let xy = umap_positions(&graph.project(Projection::StarCentroid));
        let mut recovered = 0;
        for (i, &mask) in masks
            .iter()
            .enumerate()
            .filter(|(_, m)| m.count_ones() == 2)
        {
            let mut peers: Vec<_> = (0..xy.len()).filter(|&j| j != i).collect();
            peers.sort_by(|&a, &b| {
                (xy[a] - xy[i])
                    .length_squared()
                    .total_cmp(&(xy[b] - xy[i]).length_squared())
            });
            let represented = peers[..5]
                .iter()
                .map(|&j| masks[j])
                .filter(|m| m.count_ones() == 1)
                .fold(0, |a, b| a | b);
            recovered += usize::from(represented & mask == mask);
        }
        assert!(
            recovered >= 6,
            "both sides visible for only {recovered}/16 bridges"
        );
    }

    #[test]
    fn empty_and_disconnected_scenes_have_finite_positions() {
        let graph = Hypergraph::new();
        assert!(umap_positions(&graph.project(Projection::Bipartite)).is_empty());
        let graph = graph.vertex("a", "", "");
        assert_eq!(
            umap_positions(&graph.project(Projection::StarCentroid)),
            [Vec3::ZERO]
        );
        let graph = graph
            .vertex("b", "", "")
            .hyperedge("none", Vec::<String>::new(), "");
        let p = umap_positions(&graph.project(Projection::Bipartite));
        assert_ne!(p[0], p[1]);
        assert_eq!(p[2], Vec3::ZERO);
    }
}
