import { Component, type ErrorInfo, type ReactNode } from "react";
import { Button } from "@heroui/react";
import { AlertTriangle, RotateCcw } from "lucide-react";

interface Props {
  children: ReactNode;
  scope?: string;
}

interface State {
  error: Error | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`[ErrorBoundary:${this.props.scope ?? "app"}]`, error, info);
  }

  render() {
    if (this.state.error) {
      return (
        <div className="flex h-full w-full flex-col items-center justify-center gap-4 p-8 text-center">
          <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-danger/10 text-danger">
            <AlertTriangle className="h-6 w-6" />
          </div>
          <div className="max-w-md space-y-1">
            <h2 className="text-base font-semibold">
              Произошла ошибка интерфейса
            </h2>
            <p className="text-sm text-muted">
              {this.state.error.message || "Неизвестная ошибка рендера"}
            </p>
          </div>
          <Button
            size="sm"
            variant="secondary"
            onPress={() => this.setState({ error: null })}
          >
            <RotateCcw className="h-4 w-4" />
            Попробовать снова
          </Button>
        </div>
      );
    }
    return this.props.children;
  }
}
