// The Effects wall's layout: rows of one big and one tall tile, the big one by
// turns on the left and on the right, so the outer edges stay flush for any
// number of effects. The catalog's order decides which effect gets which place,
// and each tile's picture is made in its place's shape (`record.py` in the
// catalog), so nothing is cut off.

/** Of a row's three columns a `big` tile takes two, a `tall` one one and a `full` one all. */
export type Tile = 'big' | 'tall' | 'full';

/** The tiles of `count` effects in order. A last one that is alone has the row to itself. */
export function mosaic(count: number): Tile[] {
  return Array.from({ length: count }, (_, i) => {
    if (i === count - 1 && i % 2 === 0) return 'full';
    const turned = Math.floor(i / 2) % 2 === 1;
    return (i % 2 === 0) !== turned ? 'big' : 'tall';
  });
}
