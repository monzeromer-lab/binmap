# A page built with Vite

Small, and enough to check that a sweep drives Vite and not only esbuild:

- `src/main.ts` awaits at the top of a module. Vite 8 only warns when it is asked
  to build that for ES2015 to ES2020, and the result does not run there. The
  sweep must call those builds no use.
- `src/report.ts` is loaded later, so it is not part of a first visit.

`npm ci` installs it.
