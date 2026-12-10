//! Atmospheric absorption (ISO 9613-1:1993) and the speed of sound.

use serde::{Deserialize, Serialize};

/// Atmospheric conditions of the venue.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Atmosphere {
    /// Air temperature in °C.
    pub temperature_c: f64,
    /// Relative humidity in %.
    pub humidity_pct: f64,
    /// Ambient pressure in kPa.
    pub pressure_kpa: f64,
}

impl Default for Atmosphere {
    fn default() -> Self {
        Atmosphere {
            temperature_c: 22.0,
            humidity_pct: 50.0,
            pressure_kpa: 101.325,
        }
    }
}

const T0: f64 = 293.15; // reference temperature, K
const T01: f64 = 273.16; // triple-point isotherm temperature, K
const PR: f64 = 101.325; // reference pressure, kPa

impl Atmosphere {
    pub fn is_valid(&self) -> bool {
        self.temperature_c.is_finite()
            && self.humidity_pct.is_finite()
            && self.pressure_kpa.is_finite()
            && (-30.0..=50.0).contains(&self.temperature_c)
            && (1.0..=100.0).contains(&self.humidity_pct)
            && (50.0..=120.0).contains(&self.pressure_kpa)
    }

    fn kelvin(&self) -> f64 {
        self.temperature_c + 273.15
    }

    /// Speed of sound in m/s (ideal gas, 343.2 m/s at 20 °C).
    pub fn speed_of_sound(&self) -> f64 {
        343.2 * (self.kelvin() / T0).sqrt()
    }

    /// Pure-tone attenuation coefficient α in dB per metre at frequency `f`
    /// (ISO 9613-1, equations (3)–(5) and annex B for the humidity).
    pub fn absorption_db_per_m(&self, f: f64) -> f64 {
        let t = self.kelvin();
        let pa = self.pressure_kpa / PR;
        // Molar concentration of water vapour, % (annex B).
        let c = -6.8346 * (T01 / t).powf(1.261) + 4.6151;
        let psat = 10f64.powf(c);
        let h = self.humidity_pct * psat / pa;
        // Relaxation frequencies of oxygen and nitrogen.
        let fro = pa * (24.0 + 4.04e4 * h * (0.02 + h) / (0.391 + h));
        let frn = pa
            * (t / T0).powf(-0.5)
            * (9.0 + 280.0 * h * (-4.170 * ((t / T0).powf(-1.0 / 3.0) - 1.0)).exp());
        let f2 = f * f;
        8.686
            * f2
            * (1.84e-11 / pa * (t / T0).sqrt()
                + (t / T0).powf(-2.5)
                    * (0.01275 * (-2239.1 / t).exp() / (fro + f2 / fro)
                        + 0.1068 * (-3352.0 / t).exp() / (frn + f2 / frn)))
    }

    /// Energy attenuation constant `m` (1/m) such that `E(d) = E0·exp(-m·d)`.
    pub fn energy_attenuation_per_m(&self, f: f64) -> f64 {
        self.absorption_db_per_m(f) * std::f64::consts::LN_10 / 10.0
    }

    /// Pressure amplitude factor after travelling `d` metres.
    pub fn amplitude_factor(&self, f: f64, d: f64) -> f64 {
        10f64.powf(-self.absorption_db_per_m(f) * d / 20.0)
    }
}

/// Reference values of ISO 9613-2:1996 Table 2 (attenuation in dB/km at the
/// nominal octave mid-band frequencies 63 Hz … 8 kHz, 101.325 kPa), used by the
/// validation suite.
pub const ISO9613_TABLE2: [(f64, f64, [f64; 8]); 6] = [
    (10.0, 70.0, [0.1, 0.4, 1.0, 1.9, 3.7, 9.7, 32.8, 117.0]),
    (20.0, 70.0, [0.1, 0.3, 1.1, 2.8, 5.0, 9.0, 22.9, 76.6]),
    (30.0, 70.0, [0.1, 0.3, 1.0, 3.1, 7.4, 12.7, 23.1, 59.3]),
    (15.0, 20.0, [0.3, 0.6, 1.2, 2.7, 8.2, 28.2, 88.8, 202.0]),
    (15.0, 50.0, [0.1, 0.5, 1.2, 2.2, 4.2, 10.8, 36.2, 129.0]),
    (15.0, 80.0, [0.1, 0.3, 1.1, 2.4, 4.1, 8.3, 23.7, 82.8]),
];

/// Exact (base-10) octave mid-band frequencies at which the table above is
/// computed (nominal 63 Hz … 8 kHz).
pub const ISO9613_FREQS: [f64; 8] = [
    63.0957, 125.893, 251.189, 501.187, 1000.0, 1995.26, 3981.07, 7943.28,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_of_sound() {
        let a = Atmosphere {
            temperature_c: 20.0,
            ..Default::default()
        };
        assert!((a.speed_of_sound() - 343.2).abs() < 1e-9);
    }

    #[test]
    fn matches_iso_9613_2_table_2() {
        for (t, rh, row) in ISO9613_TABLE2 {
            let a = Atmosphere {
                temperature_c: t,
                humidity_pct: rh,
                pressure_kpa: 101.325,
            };
            for (i, &f) in ISO9613_FREQS.iter().enumerate() {
                let got = a.absorption_db_per_m(f) * 1000.0;
                let want = row[i];
                // Agreement within the printed precision of the table
                // (0.1 dB/km below 100 dB/km, 1 dB/km above).
                let tol = if want < 100.0 { 0.06 } else { 0.6 };
                assert!(
                    (got - want).abs() <= tol,
                    "T={t} RH={rh} f={f}: got {got:.3} dB/km, table {want}"
                );
            }
        }
    }
}
