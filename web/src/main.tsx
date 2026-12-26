import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { RouterProvider } from "@tanstack/react-router";
import "./styles/tokens.css";
import { loadEnabledDomains } from "./domains";
import { createWorkbenchRouter } from "./router";

async function bootstrap() {
  await loadEnabledDomains();
  const router = createWorkbenchRouter();
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <RouterProvider router={router} />
    </StrictMode>,
  );
}

void bootstrap();
