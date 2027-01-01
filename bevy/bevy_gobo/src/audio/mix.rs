//! The channels of the mix, the groups they are routed through and the mix states.
//!
//! ```text
//! Sfx (the `audio::` effects) ─┐
//! Hero ────────────────────────┴─ Hero group ─────────────┐
//! Interface ───────────────────── Interface group ─────────┤
//! Impacts, Steps, Voices,                                  ├─ Sfx bus ─┐
//! Craft, Beds, Spots ──(echo send)─ World group ───────────┘           ├─ Main ─ limiter ─ output
//! Music, Stingers ──────────────── Music group ── Music bus ───────────┘
//! ```
//!
//! A channel is a pool of voices with its own volume. A group adds a low-pass filter (the muffled
//! world of the notebook, the dead world of a death). A *mix state* is a name for a setting of
//! channel gains and group filters, moved to with a fade.

/// The named channels sounds are played on. Each is a pool of voices with a cap, a volume and, for
/// the world's channels, a 3D position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Effects with no place (`audio::play`, `audio::play_loop`): in front of the hero.
    Sfx,
    /// Blows: tool on target.
    Impacts,
    /// Feet, cloth, armour.
    Steps,
    /// Creature voices.
    Voices,
    /// The trades' loops and work sounds (forge fire, saw).
    Craft,
    /// Long ambience beds.
    Beds,
    /// Single sounds scattered round the listener (a bird, a drip).
    Spots,
    /// The hero's own sounds: the candle, the heartbeat.
    Hero,
    /// Music tracks and layers.
    Music,
    /// Short musical phrases over the music.
    Stingers,
    /// Interface sounds.
    Interface,
}

/// The groups of channels: one volume node and one low-pass filter each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    World,
    Hero,
    Interface,
    Music,
}

impl Group {
    pub const COUNT: usize = 4;
    pub const ALL: [Group; 4] = [Group::World, Group::Hero, Group::Interface, Group::Music];
    pub fn name(self) -> &'static str {
        match self {
            Group::World => "World",
            Group::Hero => "Hero",
            Group::Interface => "Interface",
            Group::Music => "Music",
        }
    }
}

impl Channel {
    pub const COUNT: usize = 11;
    pub const ALL: [Channel; 11] = [
        Channel::Sfx,
        Channel::Impacts,
        Channel::Steps,
        Channel::Voices,
        Channel::Craft,
        Channel::Beds,
        Channel::Spots,
        Channel::Hero,
        Channel::Music,
        Channel::Stingers,
        Channel::Interface,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Channel::Sfx => "Sfx",
            Channel::Impacts => "Impacts",
            Channel::Steps => "Steps",
            Channel::Voices => "Voices",
            Channel::Craft => "Craft",
            Channel::Beds => "Beds",
            Channel::Spots => "Spots",
            Channel::Hero => "Hero",
            Channel::Music => "Music",
            Channel::Stingers => "Stingers",
            Channel::Interface => "Interface",
        }
    }
    pub fn from_name(n: &str) -> Option<Channel> {
        Channel::ALL
            .into_iter()
            .find(|c| c.name().eq_ignore_ascii_case(n))
    }
    pub fn index(self) -> usize {
        self as usize
    }
    /// The group the channel is routed through.
    pub fn group(self) -> Group {
        match self {
            Channel::Impacts
            | Channel::Steps
            | Channel::Voices
            | Channel::Craft
            | Channel::Beds
            | Channel::Spots => Group::World,
            Channel::Sfx | Channel::Hero => Group::Hero,
            Channel::Interface => Group::Interface,
            Channel::Music | Channel::Stingers => Group::Music,
        }
    }
    /// The bus (the volume slider of the game) the channel is under.
    pub fn bus(self) -> super::Bus {
        use super::Bus;
        match self {
            Channel::Sfx | Channel::Impacts | Channel::Steps | Channel::Craft | Channel::Hero => {
                Bus::Sfx
            }
            Channel::Beds | Channel::Spots => Bus::Ambience,
            Channel::Voices => Bus::Voices,
            Channel::Interface => Bus::Interface,
            Channel::Music | Channel::Stingers => Bus::Music,
        }
    }
    /// Does a sound on this channel have a place in the world (distance, side, muffling)?
    pub fn spatial(self) -> bool {
        self.group() == Group::World
    }
    /// The most voices the channel plays at once (the size of its pool).
    pub fn voices(self) -> usize {
        match self {
            Channel::Sfx => 12,
            Channel::Impacts => 12,
            Channel::Steps => 8,
            Channel::Voices => 10,
            Channel::Craft => 4,
            Channel::Beds => 10,
            Channel::Spots => 8,
            Channel::Hero => 6,
            Channel::Music => 8,
            Channel::Stingers => 4,
            Channel::Interface => 4,
        }
    }
    /// Who is dropped first when the 48 voices are all busy: the higher number stays.
    pub fn priority(self) -> i32 {
        match self {
            Channel::Beds | Channel::Spots => 0,
            Channel::Steps => 1,
            Channel::Impacts | Channel::Craft | Channel::Sfx => 2,
            Channel::Voices => 3,
            Channel::Interface => 4,
            Channel::Hero => 5,
            Channel::Music => 8,
            Channel::Stingers => 10,
        }
    }
    /// How much of the channel goes to the echo of the place at the start (dB; `None` is no send). A game gives its own with `GoboAudio::define_send`
    /// (`prism.sound` reads them from the mix data): near, close sounds are sent little, so that the echo only colours the place.
    pub fn echo_send_db(self) -> Option<f32> {
        match self {
            Channel::Impacts => Some(-16.0),
            Channel::Steps => Some(-20.0),
            Channel::Voices => Some(-14.0),
            Channel::Craft => Some(-14.0),
            Channel::Beds => Some(-40.0),
            Channel::Spots => Some(-16.0),
            _ => None,
        }
    }
}

/// Fully open: the cut-off of a filter that does nothing.
pub const OPEN_HZ: f32 = 20_480.0;
/// The level that means "off" for a channel gain.
pub const SILENT_DB: f32 = -80.0;

/// A setting of the mix: a gain (dB, 0 is as it is) for each channel and a low-pass cut-off for each
/// group.
#[derive(Clone, Debug, PartialEq)]
pub struct MixState {
    pub channel_db: [f32; Channel::COUNT],
    pub cutoff_hz: [f32; Group::COUNT],
    /// The level of the echo return.
    pub echo_db: f32,
}

impl Default for MixState {
    fn default() -> Self {
        MixState {
            channel_db: [0.0; Channel::COUNT],
            cutoff_hz: [OPEN_HZ; Group::COUNT],
            echo_db: 0.0,
        }
    }
}

impl MixState {
    pub fn with_channel(mut self, channel: Channel, db: f32) -> Self {
        self.channel_db[channel.index()] = db;
        self
    }
    /// Shift every channel of a group by `db`.
    pub fn with_group(mut self, group: Group, db: f32) -> Self {
        for c in Channel::ALL {
            if c.group() == group {
                self.channel_db[c.index()] += db;
            }
        }
        self
    }
    pub fn with_cutoff(mut self, group: Group, hz: f32) -> Self {
        self.cutoff_hz[group as usize] = hz.clamp(20.0, OPEN_HZ);
        self
    }
    pub fn with_echo(mut self, db: f32) -> Self {
        self.echo_db = db;
        self
    }
    /// The state `t` of the way from `self` to `to`: gains in dB, cut-offs in octaves.
    pub fn lerp(&self, to: &MixState, t: f32) -> MixState {
        let t = t.clamp(0.0, 1.0);
        if t >= 1.0 {
            return to.clone();
        }
        let mut out = self.clone();
        for i in 0..Channel::COUNT {
            out.channel_db[i] = self.channel_db[i] + (to.channel_db[i] - self.channel_db[i]) * t;
        }
        for i in 0..Group::COUNT {
            let (a, b) = (
                self.cutoff_hz[i].max(20.0).ln(),
                to.cutoff_hz[i].max(20.0).ln(),
            );
            out.cutoff_hz[i] = (a + (b - a) * t).exp().min(OPEN_HZ);
        }
        out.echo_db = self.echo_db + (to.echo_db - self.echo_db) * t;
        out
    }
}

/// The mix states every game starts with (a game defines or replaces its own with
/// `GoboAudio::define_state`): the table of `05 Sistemas/Som`.
pub fn default_states() -> Vec<(&'static str, MixState)> {
    vec![
        ("normal", MixState::default()),
        (
            "fight",
            MixState::default()
                .with_channel(Channel::Beds, -6.0)
                .with_channel(Channel::Spots, -6.0)
                .with_channel(Channel::Music, 2.0)
                .with_channel(Channel::Voices, 2.0),
        ),
        (
            "notebook",
            MixState::default()
                .with_group(Group::World, -6.0)
                .with_cutoff(Group::World, 1800.0)
                .with_channel(Channel::Music, -4.0),
        ),
        (
            "craft",
            MixState::default()
                .with_channel(Channel::Craft, 3.0)
                .with_channel(Channel::Beds, -4.0)
                .with_channel(Channel::Spots, -4.0),
        ),
        (
            "death",
            MixState::default()
                .with_group(Group::World, -20.0)
                .with_cutoff(Group::World, 400.0)
                .with_group(Group::Music, -20.0)
                .with_cutoff(Group::Music, 400.0),
        ),
        (
            "scene",
            MixState::default()
                .with_channel(Channel::Voices, 2.0)
                .with_channel(Channel::Beds, -4.0),
        ),
        (
            "pause",
            MixState::default()
                .with_group(Group::World, -10.0)
                .with_group(Group::Music, -10.0)
                .with_group(Group::Hero, -10.0)
                .with_channel(Channel::Beds, -20.5)
                .with_cutoff(Group::World, 1500.0)
                .with_cutoff(Group::Music, 1500.0),
        ),
        (
            "out",
            MixState::default()
                .with_group(Group::World, -40.0)
                .with_group(Group::Music, -40.0)
                .with_group(Group::Hero, -40.0)
                .with_cutoff(Group::World, 300.0)
                .with_cutoff(Group::Music, 300.0)
                .with_cutoff(Group::Hero, 300.0),
        ),
    ]
}

/// The echo of a place: one reverb, shared by every world channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EchoSettings {
    /// 0 a small room, 1 a cave.
    pub room_size: f32,
    /// 0 dark, 1 bright.
    pub damping: f32,
    /// 0 mono, 1 wide.
    pub width: f32,
    /// How loud the return is (dB).
    pub level_db: f32,
}

impl EchoSettings {
    /// Open air: no echo to speak of.
    pub const OPEN: EchoSettings = EchoSettings {
        room_size: 0.1,
        damping: 0.8,
        width: 1.0,
        level_db: SILENT_DB,
    };
    pub fn lerp(&self, to: &EchoSettings, t: f32) -> EchoSettings {
        let t = t.clamp(0.0, 1.0);
        let l = |a: f32, b: f32| a + (b - a) * t;
        EchoSettings {
            room_size: l(self.room_size, to.room_size),
            damping: l(self.damping, to.damping),
            width: l(self.width, to.width),
            level_db: l(self.level_db, to.level_db),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_have_names_groups_and_caps() {
        for c in Channel::ALL {
            assert_eq!(Channel::from_name(c.name()), Some(c));
            assert!(c.voices() > 0);
            assert_eq!(c.spatial(), c.group() == Group::World);
        }
        assert_eq!(Channel::COUNT, Channel::ALL.len());
    }

    #[test]
    fn a_state_lerps_in_db_and_octaves() {
        let notebook = default_states()
            .into_iter()
            .find(|(n, _)| *n == "notebook")
            .unwrap()
            .1;
        let half = MixState::default().lerp(&notebook, 0.5);
        assert!((half.channel_db[Channel::Impacts.index()] + 3.0).abs() < 1e-5);
        // the cut-off goes half way in octaves, not in hertz
        let hz = half.cutoff_hz[Group::World as usize];
        assert!(hz > 1800.0 && hz < 20_480.0);
        assert!((hz - (20_480.0f32 * 1800.0).sqrt()).abs() < 1.0);
        assert_eq!(MixState::default().lerp(&notebook, 1.0), notebook);
    }
}
