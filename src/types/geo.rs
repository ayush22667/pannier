use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use validator::Validate;

const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// A WGS84 position. The latitude bound is the one Redis GEO accepts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Validate, ToSchema)]
pub struct LatLng {
    #[serde(alias = "latitude")]
    #[validate(range(
        min = -85.05112878,
        max = 85.05112878,
        message = "must be between -85.05112878 and 85.05112878"
    ))]
    #[schema(example = 12.9716)]
    pub lat: f64,
    #[serde(alias = "lon", alias = "long", alias = "longitude")]
    #[validate(range(min = -180.0, max = 180.0, message = "must be between -180 and 180"))]
    #[schema(example = 77.5946)]
    pub lng: f64,
}

impl LatLng {
    pub const fn new(lat: f64, lng: f64) -> Self {
        Self { lat, lng }
    }

    /// Great-circle distance in metres.
    pub fn haversine_m(self, other: Self) -> f64 {
        let (lat1, lat2) = (self.lat.to_radians(), other.lat.to_radians());
        let dlat = (lat2 - lat1) / 2.0;
        let dlng = (other.lng - self.lng).to_radians() / 2.0;
        let a = dlat.sin().powi(2) + lat1.cos() * lat2.cos() * dlng.sin().powi(2);
        2.0 * EARTH_RADIUS_M * a.sqrt().min(1.0).asin()
    }

    /// Moves the point by metres north and east; accurate at city scale.
    pub fn offset_m(self, north: f64, east: f64) -> Self {
        let metres_per_degree = EARTH_RADIUS_M.to_radians();
        Self {
            lat: self.lat + north / metres_per_degree,
            lng: self.lng + east / (metres_per_degree * self.lat.to_radians().cos()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haversine_matches_a_known_distance() {
        // Bengaluru to Chennai is about 290 km.
        let d = LatLng::new(12.9716, 77.5946).haversine_m(LatLng::new(13.0827, 80.2707));
        assert!((d - 290_200.0).abs() < 1_500.0, "{d}");
    }

    #[test]
    fn offset_is_the_inverse_of_haversine_at_city_scale() {
        let origin = LatLng::new(12.9716, 77.5946);
        let d = origin.haversine_m(origin.offset_m(300.0, 400.0));
        assert!((d - 500.0).abs() < 1.0, "{d}");
    }

    #[test]
    fn long_field_names_are_accepted() {
        let p: LatLng = serde_json::from_str(r#"{"latitude":1.5,"longitude":2}"#).unwrap();
        assert_eq!(p, LatLng::new(1.5, 2.0));
    }
}
