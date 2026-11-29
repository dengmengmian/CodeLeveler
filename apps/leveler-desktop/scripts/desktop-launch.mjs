// Launch either the source Desktop or the installed Windows executable.
//
// The packaged app resolves its Runtime from resources/runtime; when
// LEVELER_DESKTOP_EXE is set this helper never passes a source-tree argument,
// so an installed acceptance cannot silently run source-mode code.
import path from 'node:path';

export function desktopLaunchOptions({ root, profile, env, timeout = 60000, extraArgs = [] }) {
  const installed = process.env.LEVELER_DESKTOP_EXE;
  if (installed) {
    return {
      executablePath: path.resolve(installed),
      args: [...(profile ? [`--user-data-dir=${profile}`] : []), ...extraArgs],
      env,
      timeout,
    };
  }
  return { args: [root, ...(profile ? [`--user-data-dir=${profile}`] : []), ...extraArgs], env, timeout };
}
