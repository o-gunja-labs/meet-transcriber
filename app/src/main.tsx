import { lazy, StrictMode, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import "./theme/index.css";
import { TooltipProvider } from "./components/ui/tooltip";

const App = lazy(() => import("./App").then((m) => ({ default: m.App })));
const LiveHud = lazy(() =>
  import("./live/LiveHud").then((m) => ({ default: m.LiveHud })),
);
const TrayPanel = lazy(() =>
  import("./tray/TrayPanel").then((m) => ({ default: m.TrayPanel })),
);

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
        <Suspense fallback={null}>
          {windowKind === "hud" ? (
            <LiveHud />
          ) : windowKind === "tray" ? (
            <TrayPanel />
          ) : (
            <App />
          )}
        </Suspense>
      </TooltipProvider>
    </QueryClientProvider>
  </StrictMode>,
);
