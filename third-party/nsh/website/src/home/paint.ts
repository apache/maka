/** A piece of TSX as HTML with its words marked for the page's code colors. */
export const paint = (code: string) => code.replace(/&/g, '&amp;').replace(/</g, '&lt;')
  .replace(/"[^"]*"|\bconst\b|\b\d+\b|\b[A-Z]\w*\b/g, (word) => `<i class="${word[0] === '"' ? 's' : word === 'const' ? 'k' : /^\d/.test(word) ? 'n' : 't'}">${word}</i>`);
