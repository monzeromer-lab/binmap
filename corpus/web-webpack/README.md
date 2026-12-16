# A page built with webpack

Small, and enough to check that a sweep drives webpack too:

- webpack does not rewrite code for older browsers. Babel does, and it goes by
  `.browserslistrc`, so the browsers are what a sweep varies.
- `webpack.config.js` keeps webpack's cache on disk. That cache does not notice
  other browsers and answers with what it made for the last ones, so the sweep
  must build without it.
- `src/late.js` is loaded later, so it is not part of a first visit.

`npm ci` installs it. Without Babel in `webpack.config.js` the builds for older
browsers must be called no use.
