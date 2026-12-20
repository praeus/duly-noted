import { createContext, useContext, useRef, useState, type ReactNode } from "react";

interface ToastApi {
  /** Show a short message for a few seconds. */
  toast: (message: string) => void;
  /** Show a command error ({kind, message}) or any thrown value. */
  report: (error: unknown) => void;
}

const ToastContext = createContext<ToastApi | null>(null);

export function useToast(): ToastApi {
  const api = useContext(ToastContext);
  if (!api) throw new Error("useToast outside <ToastProvider>");
  return api;
}

export function ToastProvider({ children }: { children: ReactNode }) {
  const [message, setMessage] = useState<string | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const [api] = useState<ToastApi>(() => {
    const toast = (text: string) => {
      setMessage(text);
      clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setMessage(null), 4000);
    };
    const report = (error: unknown) => {
      console.error(error);
      const text =
        typeof error === "object" && error !== null && "message" in error
          ? String(error.message)
          : String(error);
      toast(text);
    };
    return { toast, report };
  });

  return (
    <ToastContext.Provider value={api}>
      {children}
      <div className="toast" role="status" hidden={message === null}>
        {message}
      </div>
    </ToastContext.Provider>
  );
}

