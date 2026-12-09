const clamp = (n) => Math.min(255, Math.max(0, Math.round(n)));

export function toHex({ r, g, b }) {
  return `#${[r, g, b].map((c) => clamp(c).toString(16).padStart(2, '0')).join('')}`;
}

/**
 * Parses `#rgb` / `#rrggbb`; the leading hash is optional.
 * @returns {{r:number,g:number,b:number}|null} null when the string is not a colour.
 */
export function fromHex(input) {
  const hex = String(input).trim().replace(/^#/, '');

  if (/^[0-9a-f]{3}$/i.test(hex)) {
    return {
      r: parseInt(hex[0] + hex[0], 16),
      g: parseInt(hex[1] + hex[1], 16),
      b: parseInt(hex[2] + hex[2], 16),
    };
  }

  if (/^[0-9a-f]{6}$/i.test(hex)) {
    return {
      r: parseInt(hex.slice(0, 2), 16),
      g: parseInt(hex.slice(2, 4), 16),
      b: parseInt(hex.slice(4, 6), 16),
    };
  }

  return null;
}

export function toCss({ r, g, b }) {
  return `rgb(${r}, ${g}, ${b})`;
}

export function toRgba({ r, g, b }, alpha) {
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

export const PALETTES = [
  { id: 'ocean', outline: '#38a4ed', fill: '#79c8fa' },
  { id: 'mint', outline: '#35ae80', fill: '#77d9b1' },
  { id: 'amber', outline: '#e59b20', fill: '#f8c764' },
  { id: 'rose', outline: '#db6088', fill: '#f5a1bb' },
  { id: 'violet', outline: '#9672df', fill: '#c3a6f7' },
  { id: 'slate', outline: '#8294ad', fill: '#b3c3d9' },
];

/** Preserve the source hue, lift dark accents and keep grayscale neutral. */
export function matchingPair({ r, g, b }) {
  const channels = [r, g, b].map((n) => clamp(n) / 255);
  const hi = Math.max(...channels), lo = Math.min(...channels);
  const delta = hi - lo;
  const lightness = (hi + lo) / 2;
  const saturation = delta === 0 ? 0 : delta / (1 - Math.abs(2 * lightness - 1));
  let hue = 0;
  if (delta) {
    const [red, green, blue] = channels;
    if (hi === red) hue = ((green - blue) / delta) % 6;
    else if (hi === green) hue = (blue - red) / delta + 2;
    else hue = (red - green) / delta + 4;
    hue = (hue * 60 + 360) % 360;
  }
  const sat = saturation < 0.08 ? 0 : Math.min(0.85, Math.max(0.35, saturation));
  const level = Math.min(0.62, Math.max(0.45, lightness));
  return {
    highlight: hslToRgb(hue, sat, level),
    hotlight: hslToRgb(hue, sat * 0.85, Math.min(0.78, level + 0.14)),
  };
}

function hslToRgb(hue, saturation, lightness) {
  const a = saturation * Math.min(lightness, 1 - lightness);
  const channel = (n) => {
    const k = (n + hue / 30) % 12;
    return clamp(255 * (lightness - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))));
  };
  return { r: channel(0), g: channel(8), b: channel(4) };
}
