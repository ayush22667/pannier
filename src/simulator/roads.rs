//! The streets of the city simulations are shown in, so that riders keep to them without
//! asking a routing service.
//!
//! `roads.json` is an extract of OpenStreetMap, © OpenStreetMap contributors, ODbL 1.0.

use std::{cmp::Reverse, collections::BinaryHeap};

use serde::Deserialize;

use crate::types::LatLng;

/// The middle of the map: Mysuru.
pub const CITY: LatLng = LatLng::new(12.2958, 76.6394);
/// The map ends 2.3 km from the middle, and simulated customers live up to 1.5 km out.
const COVERS_M: f64 = 500.0;
/// Long blocks get extra points this far apart, so that somebody halfway down a street is
/// found on it, and not on a parallel one with a corner nearby.
const SPACING_M: f64 = 25.0;

#[derive(Deserialize)]
struct Map {
    points: Vec<(f64, f64)>,
    /// Indices into `points`, in the order the street runs.
    ways: Vec<Vec<usize>>,
}

pub struct Roads {
    points: Vec<LatLng>,
    /// Points from here on were added by [`SPACING_M`]; streets do not bend there.
    first_added: usize,
    /// For each point, its neighbours and the decimetres to them.
    next: Vec<Vec<(usize, u32)>>,
}

impl Roads {
    /// The streets around `near`, or `None` when the map does not show that place.
    pub fn around(near: LatLng) -> Result<Option<Self>, serde_json::Error> {
        if near.haversine_m(CITY) > COVERS_M {
            return Ok(None);
        }
        let map: Map = serde_json::from_str(include_str!("roads.json"))?;
        let mut roads = Self {
            first_added: map.points.len(),
            next: vec![Vec::new(); map.points.len()],
            points: map
                .points
                .into_iter()
                .map(|(lat, lng)| LatLng::new(lat, lng))
                .collect(),
        };
        for way in map.ways {
            for (&from, &to) in way.iter().zip(way.iter().skip(1)) {
                roads.connect(from, to);
            }
        }
        Ok(Some(roads))
    }

    fn connect(&mut self, from: usize, to: usize) {
        let (Some(&start), Some(&end)) = (self.points.get(from), self.points.get(to)) else {
            return;
        };
        let metres = start.haversine_m(end);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a few hundred metres
        let (pieces, length) = (
            (metres / SPACING_M).ceil().max(1.0) as u32,
            (metres * 10.0) as u32,
        );
        let mut last = from;
        for piece in 1..=pieces {
            let here = if piece == pieces {
                to
            } else {
                let share = f64::from(piece) / f64::from(pieces);
                self.points.push(LatLng::new(
                    start.lat + (end.lat - start.lat) * share,
                    start.lng + (end.lng - start.lng) * share,
                ));
                self.next.push(Vec::new());
                self.points.len() - 1
            };
            for (a, b) in [(last, here), (here, last)] {
                if let Some(next) = self.next.get_mut(a) {
                    next.push((b, length / pieces));
                }
            }
            last = here;
        }
    }

    fn nearest(&self, at: LatLng) -> Option<usize> {
        // Flat distance is enough to compare points of one city.
        let shrink = CITY.lat.to_radians().cos();
        let away = |point: &LatLng| (point.lat - at.lat).hypot((point.lng - at.lng) * shrink);
        self.points
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| away(a).total_cmp(&away(b)))
            .map(|(index, _)| index)
    }

    /// The place on a street nearest to `at`.
    pub fn snap(&self, at: LatLng) -> LatLng {
        self.nearest(at)
            .and_then(|index| self.points.get(index).copied())
            .unwrap_or(at)
    }

    /// Every corner of the shortest way along the streets, ending at `to`.
    pub fn way(&self, from: LatLng, to: LatLng) -> Vec<LatLng> {
        let (Some(start), Some(goal)) = (self.nearest(from), self.nearest(to)) else {
            return vec![to];
        };
        // Searched backwards, so that following `towards` from the start leads to the goal.
        let mut best = vec![u32::MAX; self.points.len()];
        let mut towards = vec![goal; self.points.len()];
        let mut open = BinaryHeap::from([Reverse((0, goal))]);
        while let Some(Reverse((so_far, here))) = open.pop() {
            if here == start {
                break;
            }
            for &(neighbour, length) in self.next.get(here).into_iter().flatten() {
                let total = so_far + length;
                if let (Some(best), Some(towards)) =
                    (best.get_mut(neighbour), towards.get_mut(neighbour))
                    && total < *best
                {
                    *best = total;
                    *towards = here;
                    open.push(Reverse((total, neighbour)));
                }
            }
        }
        let mut corners = Vec::new();
        let mut here = start;
        while here != goal {
            if here < self.first_added {
                corners.extend(self.points.get(here));
            }
            here = towards.get(here).copied().unwrap_or(goal);
        }
        corners.extend(self.points.get(goal));
        if corners.last() != Some(&to) {
            corners.push(to);
        }
        corners
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_keeps_to_the_streets() {
        let roads = Roads::around(CITY).unwrap().unwrap();
        for (from, to) in [
            ((-1_400.0, -300.0), (1_200.0, 700.0)),
            ((900.0, -1_100.0), (-800.0, 1_300.0)),
            ((0.0, 0.0), (300.0, -1_450.0)),
        ] {
            let from = roads.snap(CITY.offset_m(from.0, from.1));
            let to = roads.snap(CITY.offset_m(to.0, to.1));
            let way = roads.way(from, to);
            assert_eq!(way.last(), Some(&to));
            let mut here = from;
            let mut length = 0.0;
            for corner in way {
                // Halfway between two corners there is still a street right there.
                let middle = LatLng::new(
                    f64::midpoint(here.lat, corner.lat),
                    f64::midpoint(here.lng, corner.lng),
                );
                let off_road = middle.haversine_m(roads.snap(middle));
                assert!(off_road < SPACING_M, "{off_road} m off the road");
                length += here.haversine_m(corner);
                here = corner;
            }
            let direct = from.haversine_m(to);
            assert!(
                (direct..direct * 2.0).contains(&length),
                "{length} m for {direct} m"
            );
        }
    }

    #[test]
    fn other_cities_are_not_on_the_map() {
        assert!(
            Roads::around(LatLng::new(12.9716, 77.5946))
                .unwrap()
                .is_none()
        );
    }
}
