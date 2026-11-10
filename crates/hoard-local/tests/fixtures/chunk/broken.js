// Half-edited file: the parser sees an error, so chunking falls back to line windows.
const express = require("express");

function start(port {
  const app = express();
  app.get("/", (req, res) => res.send("ok"));
  app.listen(port);
}

module.exports = { start };
