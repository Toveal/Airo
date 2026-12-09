import { describe, expect, test } from 'bun:test';
import { fromHex, matchingPair, PALETTES } from './color.js';

describe('matching color pairs', () => {
  test('lifts a dark wallpaper accent without losing its dominant hue', () => {
    const { highlight, hotlight } = matchingPair({ r: 5, g: 20, b: 60 });
    expect(highlight.b).toBeGreaterThan(highlight.g);
    expect(highlight.g).toBeGreaterThan(highlight.r);
    expect(highlight.b).toBeGreaterThan(60);
    expect(hotlight.r + hotlight.g + hotlight.b).toBeGreaterThan(highlight.r + highlight.g + highlight.b);
  });

  test('does not introduce an arbitrary hue into monochrome wallpapers', () => {
    for (const level of [0, 20, 128, 255]) {
      const pair = matchingPair({ r: level, g: level, b: level });
      for (const color of Object.values(pair)) {
        expect(color.r).toBe(color.g);
        expect(color.g).toBe(color.b);
        expect(color.r).toBeGreaterThan(0);
        expect(color.r).toBeLessThan(255);
      }
    }
  });

  test('preserves red across the hue wraparound and clamps extreme channels', () => {
    for (const base of [{ r: 255, g: 0, b: 10 }, { r: 999, g: -20, b: 0 }]) {
      const pair = matchingPair(base);
      expect(pair.highlight.r).toBeGreaterThan(pair.highlight.g);
      expect(pair.highlight.r).toBeGreaterThan(pair.highlight.b);
      for (const color of Object.values(pair)) {
        for (const channel of Object.values(color)) {
          expect(Number.isInteger(channel)).toBe(true);
          expect(channel).toBeGreaterThanOrEqual(0);
          expect(channel).toBeLessThanOrEqual(255);
        }
      }
    }
  });

  test('every preset has a valid, distinct outline and fill', () => {
    expect(new Set(PALETTES.map((palette) => palette.id)).size).toBe(PALETTES.length);
    for (const palette of PALETTES) {
      expect(fromHex(palette.outline)).not.toBeNull();
      expect(fromHex(palette.fill)).not.toBeNull();
      expect(palette.outline).not.toBe(palette.fill);
    }
  });
});
