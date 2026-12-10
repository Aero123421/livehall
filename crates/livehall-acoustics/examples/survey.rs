//! Simulate every preset at FOH and print timings and ISO 3382 parameters.
use livehall_acoustics::{metrics, presets, simulate, ReceiverKind, Simulator};

fn main() {
    let fs = 48000.0;
    let names: Vec<String> = std::env::args().skip(1).collect();
    let list: Vec<&str> = if names.is_empty() {
        presets::PRESETS.to_vec()
    } else {
        names.iter().map(|s| s.as_str()).collect()
    };
    for name in list {
        let mut scene = presets::preset(name).unwrap();
        scene.listener.receiver = ReceiverKind::Omni;
        let mut sim = Simulator::new(fs);
        let ir = sim.simulate(&scene).unwrap();
        let i = &ir.info;
        println!(
            "== {name}: V={:.0} m3, IR {:.2} s, paths {}, rays {}, t0 {:.1} ms, cal {:.1} dB",
            i.volume_m3,
            i.ir_seconds,
            i.image_paths,
            i.rays,
            i.t0_s * 1e3,
            i.calibration_db
        );
        println!("   rig: tilt {:.1} deg, splays {:?}, sub gain {:.1} dB, sub delay {:.2} ms, top delay {:.2} ms", i.top_tilt_deg, i.splays_deg.iter().map(|v| (v*10.0).round()/10.0).collect::<Vec<_>>(), i.sub_gain_db, i.sub_delay_ms, i.top_delay_ms);
        println!("   timing: {:?}", i.timing);
        let h: Vec<f64> = ir.h[0][0]
            .iter()
            .zip(&ir.h[1][0])
            .map(|(a, b)| (*a + *b) as f64)
            .collect();
        let m = metrics::analyze(&h, fs);
        println!(
            "   Eyring T_mid {:.2} s, simulated T_mid {:?}",
            simulate::eyring_t_mid(&scene).unwrap(),
            metrics::t_mid(&m)
        );
        for b in &m {
            println!(
                "   {:>4}: EDT {:5.2} T20 {:5.2} T30 {:5.2} C80 {:6.1} D50 {:4.2} Ts {:6.1} ms",
                b.band,
                b.edt.unwrap_or(f64::NAN),
                b.t20.unwrap_or(f64::NAN),
                b.t30.unwrap_or(f64::NAN),
                b.c80,
                b.d50,
                b.ts_ms
            );
        }
        // second call: binaural at the same position (geometry cached)
        scene.listener.receiver = ReceiverKind::binaural();
        let ir2 = sim.simulate(&scene).unwrap();
        println!("   binaural re-synthesis: {:?}", ir2.info.timing);
    }
}
