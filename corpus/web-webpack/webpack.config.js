const Html = require("html-webpack-plugin");

module.exports = {
  entry: "./src/index.js",
  output: { filename: "[name].[contenthash:8].js" },
  // It does not know when the browsers change. A sweep has to build without it.
  cache: { type: "filesystem" },
  module: {
    rules: [
      {
        test: /\.js$/,
        exclude: /node_modules/,
        use: { loader: "babel-loader", options: { presets: ["@babel/preset-env"] } },
      },
    ],
  },
  plugins: [new Html({ title: "People" })],
};
