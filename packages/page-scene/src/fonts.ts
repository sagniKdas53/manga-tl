/**
 * The symbol font drawn after the text's own family (#325). Comic Neue has no ♡ and other symbols,
 * and a browser then picks a system font, which differs from machine to machine, so the editor and
 * the render measured and drew those characters differently. The app ships this one font, the
 * editor and the renderer both load it, and every font stack names it right after the family.
 */
export const SYMBOL_FALLBACK_FAMILY = "Noto Sans Symbols 2";

/** The CSS font-family list for text in `family`: the family, the symbol font, then sans-serif. */
export function fontFamilyList(family: string): string {
  return `"${family}", "${SYMBOL_FALLBACK_FAMILY}", sans-serif`;
}
