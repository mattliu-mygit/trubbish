/** `path` from the home folder `home`, such as `~/repos/app/target` for `/home/me/repos/app/target`;
 * any other path, or a name such as `Docker volume app_db`, as it is. */
export function fromHome(path: string, home: string | undefined): string {
  if (!home || home === "/") return path;
  if (path === home) return "~";
  return path.startsWith(`${home}/`) ? `~${path.slice(home.length)}` : path;
}

/**
 * `path` cut in the middle to about `max` characters, keeping its first folder and as many of its
 * last ones as fit, at least the last two, since they say what it is: such as
 * `~/Documents/…/prompting-time-impl/target`. A path that fits, or one with too few folders to
 * cut, stays whole.
 */
export function middleTruncate(path: string, max = 60): string {
  if (path.length <= max) return path;
  const parts = path.split("/");
  if (parts.length <= 4) return path;
  const head = parts.slice(0, 2);
  const tail = parts.slice(-2);
  for (let at = parts.length - 3; at >= head.length; at--) {
    const longer = [parts[at], ...tail];
    if ([...head, "…", ...longer].join("/").length > max) break;
    tail.splice(0, tail.length, ...longer);
  }
  return [...head, "…", ...tail].join("/");
}
