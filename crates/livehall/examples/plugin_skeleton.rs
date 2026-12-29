//! How a plug-in wraps the engine: one struct whose methods are the usual
//! plug-in callbacks (CLAP / VST3 / AU names differ, the shape is the same),
//! driven here by a pretend host. Run with
//!
//! ```text
//! cargo run --release --example plugin_skeleton
//! ```
//!
//! `docs/PLUGIN.md` lists which host callback maps to which call.

use livehall::{
    create_with, Controller, EngineConfig, EngineError, InputLayout, OutputLayout, ParamId,
    Processor, Settings, VenueLibrary, PARAMS,
};

struct Plugin {
    /// Scene and parameters. They exist whether or not the plug-in is
    /// active: hosts read and write parameters and state before the first
    /// activation and between two activations (sample-rate changes).
    settings: Settings,
    controller: Option<Controller>,
    processor: Option<Processor>,
}

impl Plugin {
    fn new(venue: &str) -> Result<Plugin, EngineError> {
        let scene = VenueLibrary::builtin()
            .scene(venue)
            .ok_or_else(|| EngineError::Config(format!("unknown venue {venue}")))?;
        Ok(Plugin {
            settings: Settings::new(scene)?,
            controller: None,
            processor: None,
        })
    }

    /// Host: "prepare to play" — sample rate and bus layout are known now.
    /// Main thread; may take a second (the first response is computed here).
    fn activate(
        &mut self,
        sample_rate: f64,
        inputs: InputLayout,
        outputs: OutputLayout,
    ) -> Result<(), EngineError> {
        let cfg = EngineConfig::new(sample_rate).with_layout(inputs, outputs);
        let (controller, processor) = create_with(self.settings.clone(), cfg)?;
        self.controller = Some(controller);
        self.processor = Some(processor);
        Ok(())
    }

    /// Host: "stop playing" — the engine and its worker thread go away, the
    /// settings stay.
    fn deactivate(&mut self) {
        if let Some(c) = self.controller.take() {
            self.settings = c.settings();
        }
        self.processor = None;
    }

    /// Audio thread. Any block size; never blocks or allocates.
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        match self.processor.as_mut() {
            Some(p) => p.process_multi(inputs, outputs),
            None => outputs.iter_mut().for_each(|o| o.fill(0.0)),
        }
    }

    /// Reported to the host for delay compensation and for the reverb tail.
    fn latency_samples(&self) -> usize {
        self.controller.as_ref().map_or(0, |c| c.latency_samples())
    }
    fn tail_samples(&self) -> u64 {
        self.controller.as_ref().map_or(0, |c| c.tail_samples())
    }

    /// Automation arrives normalised (0…1) from most hosts. Main thread, or
    /// a thread that may wait a moment in offline mode — not the audio
    /// thread: queue parameter events there and apply them here.
    fn set_parameter(&mut self, index: u32, normalized: f64) {
        let Some(id) = ParamId::from_index(index) else {
            return;
        };
        let value = id.denormalize(normalized);
        let _ = match &self.controller {
            Some(c) => c.set_param(id, value),
            None => self.settings.set_param(id, value),
        };
    }
    fn parameter(&self, index: u32) -> f64 {
        let Some(id) = ParamId::from_index(index) else {
            return 0.0;
        };
        id.normalize(match &self.controller {
            Some(c) => c.param(id),
            None => self.settings.param(id),
        })
    }

    /// Session save / load: works active or not.
    fn save_state(&self) -> String {
        match &self.controller {
            Some(c) => c.state_json(),
            None => self.settings.state_json(),
        }
    }
    fn load_state(&mut self, state: &str) -> Result<(), EngineError> {
        match &self.controller {
            Some(c) => c.set_state_json(state),
            None => {
                self.settings = Settings::from_state_json(state)?;
                Ok(())
            }
        }
    }

    /// Transport jumped: forget the ringing.
    fn reset(&self) {
        if let Some(c) = &self.controller {
            c.request_reset();
        }
    }

    /// The host renders offline ("bounce"): make changes synchronous so the
    /// result does not depend on how fast this computer is.
    fn set_offline(&self, offline: bool) {
        if let Some(c) = &self.controller {
            c.set_offline(offline);
        }
    }
}

fn main() -> Result<(), EngineError> {
    println!("parameters a host would see:");
    for p in PARAMS {
        println!(
            "  {:>2}  {:<18} {:>7} … {:<6} {:<3} default {:<8} {:?}",
            p.id as u32,
            p.name,
            p.min,
            p.max,
            p.unit,
            p.id.format(p.default),
            p.cost
        );
    }

    // A session: the host sets a parameter before anything is active, then
    // activates: stereo track, binaural monitoring, at 44.1 kHz.
    let mut plugin = Plugin::new("theater")?;
    plugin.set_parameter(
        ParamId::OutputGain as u32,
        ParamId::OutputGain.normalize(-3.0),
    );
    plugin.activate(44_100.0, InputLayout::Stereo, OutputLayout::Receiver)?;
    println!(
        "\nactivated: latency {} samples, tail {:.2} s",
        plugin.latency_samples(),
        plugin.tail_samples() as f64 / 44_100.0
    );

    // An offline bounce with automation: walk to the back while playing.
    plugin.set_offline(true);
    let block = 512;
    let input: Vec<f32> = (0..block).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
    let (mut left, mut right) = (vec![0f32; block], vec![0f32; block]);
    let mut energy = 0.0f64;
    for k in 0..200 {
        if k % 50 == 0 {
            plugin.set_parameter(ParamId::ListenerY as u32, 0.2 + 0.2 * (k / 50) as f64);
        }
        plugin.process(&[&input, &input], &mut [&mut left, &mut right]);
        energy += left.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
    }
    println!(
        "bounced {:.1} s, listener now at {:.0} % of the way to the back, output energy {energy:.3}",
        200.0 * block as f64 / 44_100.0,
        100.0 * plugin.parameter(ParamId::ListenerY as u32)
    );

    // The host changes the sample rate: deactivate, activate. Nothing is lost,
    // and parameters and state can be read in between.
    plugin.reset();
    plugin.deactivate();
    let state = plugin.save_state();
    println!(
        "inactive: listener still at {:.0} %, gain {}, state of {} bytes",
        100.0 * plugin.parameter(ParamId::ListenerY as u32),
        ParamId::OutputGain
            .format(ParamId::OutputGain.denormalize(plugin.parameter(ParamId::OutputGain as u32))),
        state.len()
    );
    plugin.activate(96_000.0, InputLayout::Stereo, OutputLayout::Receiver)?;
    plugin.deactivate();

    // The session is closed and opened again, with another bus layout.
    let mut reopened = Plugin::new("club")?;
    reopened.load_state(&state)?;
    reopened.activate(48_000.0, InputLayout::Mono, OutputLayout::Ambisonics)?;
    println!(
        "reopened at 48 kHz, mono in, ambisonics out: listener at {:.0} %, gain {}",
        100.0 * reopened.parameter(ParamId::ListenerY as u32),
        ParamId::OutputGain.format(
            ParamId::OutputGain.denormalize(reopened.parameter(ParamId::OutputGain as u32))
        ),
    );
    Ok(())
}
