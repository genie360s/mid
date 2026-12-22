// The sounds a finished download can make, played with Web Audio: no files to ship, the same on
// every system. Each is a few struck notes, [start (s), frequency (Hz)], through one voice.
const SOUNDS = {
  kalimba: { name: "Kalimba", notes: [[0, 523.25], [0.11, 659.25], [0.22, 880]], partials: [[1, 1], [5.4, 0.12]], decay: 0.9 },
  marimba: { name: "Marimba", notes: [[0, 392], [0.13, 587.33]], partials: [[1, 1], [4, 0.25]], decay: 0.45 },
  ngoma: { name: "Ngoma", notes: [[0, 98], [0.16, 98], [0.3, 147]], partials: [[1, 1], [1.6, 0.4]], decay: 0.3, drop: 0.6 },
  bell: { name: "Bell", notes: [[0, 1046.5]], partials: [[1, 1], [2.76, 0.35], [5.4, 0.15]], decay: 1.4 },
};
export const SOUND_NAMES = Object.entries(SOUNDS).map(([key, s]) => [key, s.name]);

let audio;
let last = 0;
/** Play the sound called `key`; anything else ("none") is silence. */
export async function play(key) {
  const sound = Object.hasOwn(SOUNDS, key) ? SOUNDS[key] : null;
  if (!sound || Date.now() - last < 700) return; // several finishing together ring once
  last = Date.now();
  audio ??= new AudioContext();
  await audio.resume();
  const from = audio.currentTime + 0.05;
  for (const [start, frequency] of sound.notes) {
    for (const [ratio, level] of sound.partials) {
      const at = from + start;
      const end = at + sound.decay / Math.sqrt(ratio); // overtones die away first
      const tone = audio.createOscillator();
      const gain = audio.createGain();
      tone.frequency.setValueAtTime(frequency * ratio, at);
      if (sound.drop) tone.frequency.exponentialRampToValueAtTime(frequency * ratio * sound.drop, end); // a drum skin
      gain.gain.setValueAtTime(0.0001, at);
      gain.gain.exponentialRampToValueAtTime(0.28 * level, at + 0.006);
      gain.gain.exponentialRampToValueAtTime(0.0001, end);
      tone.connect(gain).connect(audio.destination);
      tone.start(at);
      tone.stop(end);
    }
  }
}
