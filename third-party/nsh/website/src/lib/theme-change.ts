// The theme change: the whole page crosses over to the new theme at once, in one
// short fade the browser draws from two pictures of the page (`global.css`,
// "The theme change"). The controls' own transitions rest meanwhile, or each
// would arrive in its own time.

/** Runs `change`, which sets the page's theme, in a short fade; at once with
 * reduced motion or where the browser has no view transitions. */
export function fadeTheme(change: () => void) {
  const root = document.documentElement;
  root.toggleAttribute('data-theme-changing', true);
  const done = () => root.toggleAttribute('data-theme-changing', false);
  if (!document.startViewTransition || document.hidden || matchMedia('(prefers-reduced-motion: reduce)').matches) {
    change();
    requestAnimationFrame(() => requestAnimationFrame(done));
    return;
  }
  document.startViewTransition(change).finished.then(done, done);
}
