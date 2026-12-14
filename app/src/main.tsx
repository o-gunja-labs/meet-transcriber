import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./theme/heroui.css";
import "./theme/scrollbars.css";
import "./theme/tokens.css";
import { App } from "./app/App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
