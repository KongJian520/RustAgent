import React from "react";
import ReactDOM from "react-dom/client";
import "../styles/tokens.css";
import { ObservatoryApp } from "./ObservatoryApp";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <ObservatoryApp />
  </React.StrictMode>,
);
