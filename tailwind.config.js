/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./ui/src/**/*.{js,ts}"],
  theme: {
    extend: {
      fontFamily: {
        // DM Mono is the project typeface (see memory/design.md).
        mono: ['"DM Mono"', "ui-monospace", "SFMono-Regular", "monospace"],
      },
      colors: {
        // mid brand palette — premium dark. See memory/design.md for tokens.
        mid: {
          bg: "#0b0c0e", // app background (deepest)
          surface: "#131519", // panels, sidebar
          elevated: "#1a1d23", // cards, inputs, hovered rows
          border: "#242933", // hairline borders, progress track
          text: "#e7e9ec", // primary text
          muted: "#868d99", // secondary text
          faint: "#5b616c", // tertiary / disabled
          accent: "#5eead4", // emphasis, progress fill (teal)
          accent2: "#2dd4bf", // primary button base
          success: "#4ade80",
          warn: "#fbbf24",
          danger: "#f87171",
        },
      },
      boxShadow: {
        premium: "0 1px 0 0 rgba(255,255,255,0.03) inset, 0 8px 24px -12px rgba(0,0,0,0.6)",
      },
    },
  },
  plugins: [],
};
