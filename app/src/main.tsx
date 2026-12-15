import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import "./theme/index.css";
import { TooltipProvider } from "./components/ui/tooltip";
import { App } from "./App";
import { LiveHud } from "./live/LiveHud";
import { TrayPanel } from "./tray/TrayPanel";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: 1,
      refetchOnWindowFocus: false,
    },
  },
});

const windowKind = new URLSearchParams(window.location.search).get("window");
document.documentElement.dataset.window =
  windowKind === "hud" || windowKind === "tray" ? windowKind : "main";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <TooltipProvider delayDuration={300}>
        {windowKind === "hud" ? (
          <LiveHud />
        ) : windowKind === "tray" ? (
          <TrayPanel />
        ) : (
          <App />
        )}
      </TooltipProvider>
    </QueryClientProvider>
  </StrictMode>,
);
