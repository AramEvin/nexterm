import { useEffect, useReducer, useRef, useState } from "react";
import {
  Eye,
  Keyboard,
  Loader2,
  Maximize,
  RotateCw,
  ScanSearch,
  ShieldAlert,
  Unplug,
  X,
} from "lucide-react";

import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { reconnectTab } from "@/lib/connect";
import type { VncController } from "@/lib/vnc";
import { tabTarget, useSessionStore, type SessionTab } from "@/stores/session";

interface VncViewProps {
  tab: SessionTab;
  vnc: VncController;
  visible: boolean;
}

/** A VNC remote desktop tab. Stays mounted while hidden so the picture survives. */
export function VncView({ tab, vnc, visible }: VncViewProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const viewportRef = useRef<HTMLDivElement>(null);
  const closeTab = useSessionStore((s) => s.closeTab);
  const [fit, setFit] = useState(true);
  const [box, setBox] = useState({ w: 0, h: 0 });
  // Re-render when the remote size or name changes.
  const [, refresh] = useReducer((n: number) => n + 1, 0);

  useEffect(() => {
    if (hostRef.current) vnc.mount(hostRef.current);
    return vnc.subscribe(refresh);
  }, [vnc]);

  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;
    const observer = new ResizeObserver(() => {
      setBox({ w: el.clientWidth, h: el.clientHeight });
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }, []);

  useEffect(() => {
    if (visible) vnc.repaint();
    if (visible && tab.state === "connected") vnc.focus();
  }, [visible, tab.state, vnc]);

  // Fit: scale down (never up) to the viewport, keep the aspect ratio.
  const scale =
    fit && vnc.width > 0 && box.w > 0 ? Math.min(1, box.w / vnc.width, box.h / vnc.height) : 1;
  const { width, height } = vnc;
  useEffect(() => {
    vnc.setScale(scale);
  }, [vnc, scale, width, height]);

  const close = () => void closeTab(tab.id);
  const connected = tab.state === "connected";

  return (
    <div data-pane-id={tab.id} className="relative flex h-full flex-col overflow-hidden">
      <div className="bg-sidebar text-muted-foreground flex h-8 shrink-0 items-center gap-1 border-b px-2 text-xs">
        <span className="truncate" title={tabTarget(tab)}>
          {vnc.name || tabTarget(tab)}
        </span>
        {vnc.width > 0 && (
          <span className="tabular-nums">
            · {vnc.width}×{vnc.height}
            {scale < 1 && ` · ${String(Math.round(scale * 100))}%`}
          </span>
        )}
        {tab.unencrypted && (
          <span
            className="ml-1 flex items-center gap-1 rounded border border-amber-500/50 px-1 text-[10px] font-medium text-amber-300"
            title="VNC traffic is not encrypted. Set an SSH jump host in the session to tunnel it."
          >
            <ShieldAlert className="size-3" /> Unencrypted
          </span>
        )}
        {vnc.viewOnly && (
          <span className="ml-1 flex items-center gap-1 rounded border px-1 text-[10px] font-medium">
            <Eye className="size-3" /> View only
          </span>
        )}
        <div className="ml-auto flex items-center gap-1">
          <ToolButton
            label={fit ? "Actual size (100%)" : "Fit to window"}
            onClick={() => {
              setFit((f) => !f);
            }}
          >
            {fit ? <ScanSearch /> : <Maximize />}
          </ToolButton>
          <ToolButton
            label="Send Ctrl+Alt+Del"
            disabled={!connected || vnc.viewOnly}
            onClick={() => {
              vnc.ctrlAltDel();
            }}
          >
            <Keyboard />
          </ToolButton>
        </div>
      </div>
      {tab.state === "closed" && (
        <div
          role="status"
          className="bg-destructive/15 border-destructive/30 text-foreground flex items-center gap-3 border-b px-4 py-2 text-sm"
        >
          <Unplug className="text-destructive size-4 shrink-0" />
          <span className="min-w-0 flex-1 truncate">
            <strong className="font-medium">Disconnected.</strong> {tab.closedReason}
          </span>
          {tab.connectionId !== null && (
            <Button size="sm" onClick={() => void reconnectTab(tab.id)}>
              <RotateCw /> Reconnect
            </Button>
          )}
          <Button size="sm" variant="outline" onClick={close}>
            <X /> Close tab
          </Button>
        </div>
      )}
      {tab.state === "connecting" && (
        <div
          role="status"
          className="bg-muted/50 text-muted-foreground flex items-center gap-2 border-b px-4 py-2 text-sm"
        >
          <Loader2 className="size-4 animate-spin" /> Connecting to {tabTarget(tab)}…
        </div>
      )}
      <div
        ref={viewportRef}
        className={
          fit
            ? "flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-black"
            : "min-h-0 flex-1 overflow-auto bg-black"
        }
        data-testid="vnc-viewport"
      >
        <div ref={hostRef} className={connected ? "leading-[0]" : "leading-[0] opacity-50"} />
      </div>
    </div>
  );
}

function ToolButton({
  label,
  disabled,
  onClick,
  children,
}: {
  label: string;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={label}
          disabled={disabled}
          onClick={onClick}
        >
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}
