import { useMemo, useState, type SyntheticEvent } from "react";
import { Check, Gauge, Loader2, Route, Save, Star } from "lucide-react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { IpcError } from "@/lib/ipc";
import { buildIndex, folderPath, parseTags, SESSION_COLORS } from "@/lib/library";
import { cn } from "@/lib/utils";
import { useDialogStore, type EditorTarget } from "@/stores/dialogs";
import { hopLabel, jumpCandidates, jumpChain, MAX_JUMP_HOPS } from "@/lib/jump";
import { toInput, useLibraryStore } from "@/stores/library";
import { useVaultStore } from "@/stores/vault";
import {
  LocalFields,
  RdpFields,
  SerialFields,
  selectClass,
} from "@/components/dialogs/ProtocolFields";
import {
  DEFAULT_RDP,
  DEFAULT_SERIAL,
  hasLogin,
  hasUsername,
  isFileProtocol,
  isNetworkProtocol,
  type LocalOptions,
  type AuthMethod,
  type Protocol,
  type SavedSession,
  type SessionInput,
} from "@/types/library";

/** Protocols shown in the picker. */
const PROTOCOLS: { value: string; label: string; available: boolean }[] = [
  { value: "ssh", label: "SSH", available: true },
  { value: "ftps", label: "FTPS", available: true },
  { value: "ftp", label: "FTP (unencrypted)", available: true },
  { value: "telnet", label: "Telnet (unencrypted)", available: true },
  { value: "serial", label: "Serial (COM port)", available: true },
  { value: "local", label: "Local terminal", available: true },
  { value: "rdp", label: "RDP (Windows Remote Desktop)", available: true },
  { value: "vnc", label: "VNC", available: true },
];

/** Which credential kind each login method uses (agent uses none). */
const STANDARD_PORTS = ["22", "21", "23", "3389", "5900"];
const DEFAULT_PORT: Partial<Record<Protocol, string>> = {
  ssh: "22",
  ftp: "21",
  ftps: "21",
  telnet: "23",
  rdp: "3389",
  vnc: "5900",
};
const DEFAULT_LOCAL: LocalOptions = { shell: "powershell", wslDistro: "" };

function shellLabel(o: LocalOptions): string {
  const names: Record<LocalOptions["shell"], string> = {
    powershell: "PowerShell",
    pwsh: "PowerShell 7",
    cmd: "Command Prompt",
    wsl: "WSL",
    default: "Shell",
  };
  return o.wslDistro ? `${names[o.shell]} · ${o.wslDistro}` : names[o.shell];
}

const CREDENTIAL_KIND: Record<AuthMethod, "password" | "key" | null> = {
  password: "password",
  publickey: "key",
  agent: null,
  "keyboard-interactive": "password",
};

const AUTH_HINT: Record<AuthMethod, string> = {
  password: "Without a saved credential you're asked for the password when connecting.",
  publickey: "Uses a private key stored in the vault.",
  agent: "Uses keys loaded in the Windows OpenSSH agent or Pageant; nothing is stored here.",
  "keyboard-interactive":
    "For servers with one-time codes. A saved password answers the password question automatically.",
};

function blankInput(folderId: string | null): SessionInput {
  return {
    folderId,
    name: "",
    protocol: "ssh",
    host: "",
    port: 22,
    username: "",
    authMethod: "password",
    credentialId: null,
    color: null,
    notes: "",
    favorite: false,
    resourceMonitor: true,
    jumpHostId: null,
    options: {},
    tags: [],
  };
}

/** Create or edit a saved session. No password field: that comes with the vault. */
export function SessionEditorDialog() {
  const target = useDialogStore((s) => s.editor);
  const close = useDialogStore((s) => s.closeEditor);
  const [saving, setSaving] = useState(false);

  return (
    <Dialog
      open={target !== null}
      onOpenChange={(next) => {
        if (!next && !saving) close();
      }}
    >
      <DialogContent className="max-h-[92vh] overflow-y-auto sm:max-w-lg">
        {target && (
          <EditorForm
            key={target.mode === "edit" ? target.session.id : `new:${target.folderId ?? ""}`}
            target={target}
            saving={saving}
            setSaving={setSaving}
            onDone={close}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

interface EditorFormProps {
  target: EditorTarget;
  saving: boolean;
  setSaving: (saving: boolean) => void;
  onDone: () => void;
}

function EditorForm({ target, saving, setSaving, onDone }: EditorFormProps) {
  const folders = useLibraryStore((s) => s.folders);
  const sessions = useLibraryStore((s) => s.sessions);
  const createSession = useLibraryStore((s) => s.createSession);
  const updateSession = useLibraryStore((s) => s.updateSession);
  const credentials = useVaultStore((s) => s.credentials);
  const vaultStatus = useVaultStore((s) => s.status);
  const openCredentials = useDialogStore((s) => s.openCredentials);

  const initial = target.mode === "edit" ? toInput(target.session) : blankInput(target.folderId);
  const [form, setForm] = useState<SessionInput>(initial);
  const [port, setPort] = useState(String(initial.port));
  const [tags, setTags] = useState(initial.tags.join(", "));
  const [error, setError] = useState<string | null>(null);

  // Folder picker options, labelled by path.
  const folderOptions = useMemo(() => {
    const index = buildIndex(folders, sessions);
    return folders
      .map((f) => ({ id: f.id, path: folderPath(index, f.id) }))
      .sort((a, b) => a.path.localeCompare(b.path));
  }, [folders, sessions]);

  const update = (patch: Partial<SessionInput>) => {
    setForm((f) => ({ ...f, ...patch }));
  };

  async function onSubmit(e: SyntheticEvent<HTMLFormElement>) {
    e.preventDefault();
    const portNum = Number(port);
    const network = isNetworkProtocol(form.protocol);
    const serial = form.protocol === "serial" ? (form.options.serial ?? DEFAULT_SERIAL) : null;
    const local = form.protocol === "local" ? (form.options.local ?? DEFAULT_LOCAL) : null;
    const vnc = form.protocol === "vnc" ? (form.options.vnc ?? { viewOnly: false }) : null;
    const rdp = form.protocol === "rdp" ? (form.options.rdp ?? DEFAULT_RDP) : null;
    if (network && !form.host.trim()) {
      setError("Host is required.");
      return;
    }
    if (network && (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535)) {
      setError("Port must be between 1 and 65535.");
      return;
    }
    if (serial && !serial.port.trim()) {
      setError("Enter the serial port (for example COM3).");
      return;
    }
    // Serial and local sessions keep their settings in `options`; Rust fills host.
    const fallbackName = serial ? serial.port.trim() : local ? shellLabel(local) : form.host.trim();
    const input: SessionInput = {
      ...form,
      name: form.name.trim() || fallbackName,
      host: network ? form.host.trim() : "",
      username: hasUsername(form.protocol) ? form.username.trim() : "",
      port: network ? portNum : 1,
      options: serial ? { serial } : local ? { local } : vnc ? { vnc } : rdp ? { rdp } : {},
      // VNC logs in with a password only.
      authMethod: form.protocol === "vnc" ? "password" : form.authMethod,
      tags: parseTags(tags),
    };
    setSaving(true);
    setError(null);
    try {
      if (target.mode === "edit") await updateSession(target.session.id, input);
      else await createSession(input);
      onDone();
    } catch (err) {
      setError(err instanceof IpcError ? err.message : "Could not save the session.");
    } finally {
      setSaving(false);
    }
  }

  const editing = target.mode === "edit";

  return (
    <form onSubmit={(e) => void onSubmit(e)} className="grid gap-4" autoComplete="off">
      <DialogHeader>
        <DialogTitle>{editing ? "Edit session" : "New session"}</DialogTitle>
        <DialogDescription>
          Host, port and login options. Passwords and keys are stored encrypted in the vault, never
          in the session list.
        </DialogDescription>
      </DialogHeader>

      <div className="grid grid-cols-[1fr_10rem] gap-3">
        <div className="grid gap-1.5">
          <Label htmlFor="se-name">Name</Label>
          <Input
            id="se-name"
            autoFocus
            placeholder="Defaults to the host"
            value={form.name}
            maxLength={128}
            onChange={(e) => {
              update({ name: e.target.value });
            }}
          />
        </div>
        <div className="grid gap-1.5">
          <Label htmlFor="se-protocol">Protocol</Label>
          <select
            id="se-protocol"
            className={selectClass}
            value={form.protocol}
            onChange={(e) => {
              const protocol = e.target.value as Protocol;
              // Keep a custom port; swap the standard one.
              if (STANDARD_PORTS.includes(port) || port === "1") {
                setPort(DEFAULT_PORT[protocol] ?? "22");
              }
              const ftp = isFileProtocol(protocol) || protocol === "vnc";
              const keep = credentials.find((c) => c.id === form.credentialId);
              update({
                protocol,
                // FTP logs in with a password only, and directly.
                authMethod: ftp ? "password" : form.authMethod,
                jumpHostId: protocol === "ssh" || protocol === "vnc" ? form.jumpHostId : null,
                options: {
                  serial:
                    protocol === "serial" ? (form.options.serial ?? DEFAULT_SERIAL) : undefined,
                  local: protocol === "local" ? (form.options.local ?? DEFAULT_LOCAL) : undefined,
                  vnc: protocol === "vnc" ? (form.options.vnc ?? { viewOnly: false }) : undefined,
                  rdp: protocol === "rdp" ? (form.options.rdp ?? DEFAULT_RDP) : undefined,
                },
                credentialId: ftp && keep?.kind === "key" ? null : form.credentialId,
              });
            }}
          >
            {PROTOCOLS.map((p) => (
              <option key={p.value} value={p.value} disabled={!p.available}>
                {p.label}
              </option>
            ))}
          </select>
        </div>
      </div>

      {isNetworkProtocol(form.protocol) && (
        <div className="grid grid-cols-[1fr_6rem] gap-3">
          <div className="grid gap-1.5">
            <Label htmlFor="se-host">Host</Label>
            <Input
              id="se-host"
              placeholder="server.example.com"
              value={form.host}
              spellCheck={false}
              onChange={(e) => {
                update({ host: e.target.value });
              }}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="se-port">Port</Label>
            <Input
              id="se-port"
              inputMode="numeric"
              value={port}
              onChange={(e) => {
                setPort(e.target.value);
              }}
            />
          </div>
        </div>
      )}
      {form.protocol === "serial" && (
        <SerialFields
          value={form.options.serial ?? DEFAULT_SERIAL}
          onChange={(serial) => {
            update({ options: { serial } });
          }}
        />
      )}
      {form.protocol === "local" && (
        <LocalFields
          value={form.options.local ?? DEFAULT_LOCAL}
          onChange={(local) => {
            update({ options: { local } });
          }}
        />
      )}
      {form.protocol === "rdp" && (
        <RdpFields
          value={form.options.rdp ?? DEFAULT_RDP}
          onChange={(rdp) => {
            update({ options: { rdp } });
          }}
        />
      )}
      {form.protocol === "vnc" && form.jumpHostId === null && (
        <p
          role="note"
          className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-1.5 text-xs text-amber-200"
        >
          VNC sends the screen and your typing unencrypted (only the password is protected). Pick a
          saved SSH session under &quot;SSH tunnel&quot; below to encrypt it.
        </p>
      )}
      {form.protocol === "telnet" && (
        <p
          role="note"
          className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-1.5 text-xs text-amber-200"
        >
          Telnet sends everything, including your password, unencrypted. You log in on the terminal
          screen. Use it for switches and old devices on trusted networks; prefer SSH.
        </p>
      )}

      <div className="grid grid-cols-2 gap-3">
        {hasUsername(form.protocol) && (
          <div className="grid gap-1.5">
            <Label htmlFor="se-user">Username</Label>
            <Input
              id="se-user"
              placeholder="Ask when connecting"
              value={form.username}
              spellCheck={false}
              onChange={(e) => {
                update({ username: e.target.value });
              }}
            />
          </div>
        )}
        <div className="grid gap-1.5">
          <Label htmlFor="se-folder">Folder</Label>
          <select
            id="se-folder"
            className={selectClass}
            value={form.folderId ?? ""}
            onChange={(e) => {
              update({ folderId: e.target.value || null });
            }}
          >
            <option value="">(top level)</option>
            {folderOptions.map((f) => (
              <option key={f.id} value={f.id}>
                {f.path}
              </option>
            ))}
          </select>
        </div>
      </div>

      {hasLogin(form.protocol) && (
        <fieldset className="grid gap-2 rounded-md border p-3">
          <legend className="px-1 text-sm font-medium">Login</legend>
          <div className="grid grid-cols-2 gap-3">
            {isFileProtocol(form.protocol) ? (
              <div className="grid gap-1.5">
                <Label>Method</Label>
                <p className="text-muted-foreground flex h-9 items-center text-sm">Password</p>
              </div>
            ) : (
              <div className="grid gap-1.5">
                <Label htmlFor="se-auth">Method</Label>
                <select
                  id="se-auth"
                  className={selectClass}
                  value={form.authMethod}
                  onChange={(e) => {
                    const authMethod = e.target.value as AuthMethod;
                    // A credential of the wrong kind doesn't apply to the new method.
                    const keep = credentials.find((c) => c.id === form.credentialId);
                    const fits = keep !== undefined && keep.kind === CREDENTIAL_KIND[authMethod];
                    update({ authMethod, credentialId: fits ? form.credentialId : null });
                  }}
                >
                  <option value="password">Password</option>
                  <option value="publickey">Private key</option>
                  <option value="agent">SSH agent (OpenSSH / Pageant)</option>
                  <option value="keyboard-interactive">Keyboard-interactive (2FA)</option>
                </select>
              </div>
            )}
            {form.authMethod !== "agent" && (
              <div className="grid gap-1.5">
                <Label htmlFor="se-cred">Saved credential</Label>
                <select
                  id="se-cred"
                  className={selectClass}
                  value={form.credentialId ?? ""}
                  onChange={(e) => {
                    update({ credentialId: e.target.value || null });
                  }}
                >
                  <option value="">
                    {form.authMethod === "publickey"
                      ? "(folder default)"
                      : "(folder default, or ask)"}
                  </option>
                  {credentials
                    .filter((c) => c.kind === CREDENTIAL_KIND[form.authMethod])
                    .map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.name}
                        {c.username ? ` (${c.username})` : ""}
                      </option>
                    ))}
                </select>
              </div>
            )}
          </div>
          {form.protocol === "ftp" && (
            <p
              role="note"
              className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-1.5 text-xs text-amber-200"
            >
              Plain FTP sends the password and files unencrypted. Use it only on trusted networks;
              prefer SFTP or FTPS.
            </p>
          )}
          <p className="text-muted-foreground text-xs">
            {AUTH_HINT[form.authMethod]}{" "}
            <button type="button" className="text-brand hover:underline" onClick={openCredentials}>
              {vaultStatus?.initialized === false
                ? "Set up the vault to save passwords and keys."
                : "Manage credentials…"}
            </button>
          </p>
        </fieldset>
      )}

      {form.protocol === "vnc" && (
        <fieldset className="grid gap-2 rounded-md border p-3">
          <legend className="px-1 text-sm font-medium">VNC password</legend>
          <div className="grid gap-1.5">
            <Label htmlFor="se-vnc-cred">Saved credential</Label>
            <select
              id="se-vnc-cred"
              className={selectClass}
              value={form.credentialId ?? ""}
              onChange={(e) => {
                update({ credentialId: e.target.value || null });
              }}
            >
              <option value="">(folder default, or ask)</option>
              {credentials
                .filter((c) => c.kind === "password")
                .map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
            </select>
          </div>
          <p className="text-muted-foreground text-xs">
            Servers without a password connect directly. VNC uses only the first 8 characters of a
            password.{" "}
            <button type="button" className="text-brand hover:underline" onClick={openCredentials}>
              {vaultStatus?.initialized === false
                ? "Set up the vault to save passwords."
                : "Manage credentials…"}
            </button>
          </p>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              className="accent-brand size-4"
              checked={form.options.vnc?.viewOnly ?? false}
              onChange={(e) => {
                update({ options: { vnc: { viewOnly: e.target.checked } } });
              }}
            />
            View only (don&apos;t send keyboard and mouse)
          </label>
        </fieldset>
      )}

      {(form.protocol === "ssh" || form.protocol === "vnc") && (
        <JumpHostField
          tunnel={form.protocol === "vnc"}
          sessions={sessions}
          selfId={editing ? target.session.id : null}
          value={form.jumpHostId}
          name={form.name || form.host || "this session"}
          onChange={(jumpHostId) => {
            update({ jumpHostId });
          }}
        />
      )}

      <div className="grid gap-1.5">
        <Label htmlFor="se-tags">Tags</Label>
        <Input
          id="se-tags"
          placeholder="prod, db, eu-west"
          value={tags}
          onChange={(e) => {
            setTags(e.target.value);
          }}
        />
      </div>

      <div className="grid gap-1.5">
        <span className="text-sm font-medium">Colour</span>
        <div className="flex items-center gap-2" role="radiogroup" aria-label="Colour">
          <button
            type="button"
            role="radio"
            aria-checked={form.color === null}
            aria-label="No colour"
            onClick={() => {
              update({ color: null });
            }}
            className={cn(
              "text-muted-foreground flex size-6 items-center justify-center rounded-full border text-xs",
              form.color === null && "ring-ring ring-2 ring-offset-1",
            )}
          >
            ∅
          </button>
          {SESSION_COLORS.map((c) => (
            <button
              key={c}
              type="button"
              role="radio"
              aria-checked={form.color === c}
              aria-label={c}
              onClick={() => {
                update({ color: c });
              }}
              className={cn(
                "flex size-6 items-center justify-center rounded-full",
                form.color === c && "ring-ring ring-2 ring-offset-1",
              )}
              style={{ backgroundColor: c }}
            >
              {form.color === c && <Check className="size-3.5 text-white" />}
            </button>
          ))}
        </div>
      </div>

      <div className="grid gap-1.5">
        <Label htmlFor="se-notes">Notes</Label>
        <textarea
          id="se-notes"
          rows={3}
          maxLength={4000}
          value={form.notes}
          onChange={(e) => {
            update({ notes: e.target.value });
          }}
          className="border-input dark:bg-input/30 focus-visible:border-ring focus-visible:ring-ring/50 rounded-md border bg-transparent px-3 py-2 text-sm outline-none focus-visible:ring-[3px]"
        />
      </div>

      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          className="accent-brand size-4"
          checked={form.favorite}
          onChange={(e) => {
            update({ favorite: e.target.checked });
          }}
        />
        <Star className="size-3.5" /> Favourite
      </label>

      {form.protocol === "ssh" && (
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            className="accent-brand size-4"
            checked={form.resourceMonitor}
            onChange={(e) => {
              update({ resourceMonitor: e.target.checked });
            }}
          />
          <Gauge className="size-3.5" /> Show resource bar (CPU, RAM, disk)
        </label>
      )}

      {error && (
        <p role="alert" className="text-destructive text-sm">
          {error}
        </p>
      )}

      <DialogFooter>
        <Button type="button" variant="outline" onClick={onDone} disabled={saving}>
          Cancel
        </Button>
        <Button type="submit" disabled={saving}>
          {saving ? <Loader2 className="animate-spin" /> : <Save />}
          {editing ? "Save" : "Create"}
        </Button>
      </DialogFooter>
    </form>
  );
}

function JumpHostField({
  tunnel = false,
  sessions,
  selfId,
  value,
  name,
  onChange,
}: {
  /** VNC: the SSH server the VNC connection is tunnelled through. */
  tunnel?: boolean;
  sessions: SavedSession[];
  selfId: string | null;
  value: string | null;
  name: string;
  onChange: (id: string | null) => void;
}) {
  const candidates = jumpCandidates(sessions, selfId);
  const chain = jumpChain(sessions, value);
  return (
    <div className="grid gap-1.5">
      <Label htmlFor="se-jump" className="flex items-center gap-1.5">
        <Route className="size-3.5" /> {tunnel ? "SSH tunnel" : "Jump host (ProxyJump)"}
      </Label>
      <select
        id="se-jump"
        className={selectClass}
        value={value ?? ""}
        onChange={(e) => {
          onChange(e.target.value || null);
        }}
      >
        <option value="">{tunnel ? "(none, unencrypted)" : "(none, connect directly)"}</option>
        {candidates.map((s) => (
          <option key={s.id} value={s.id}>
            {s.name === hopLabel(s) ? s.name : `${s.name} (${hopLabel(s)})`}
          </option>
        ))}
      </select>
      {tunnel && chain.length > 0 ? (
        <p className="text-muted-foreground text-xs" data-testid="jump-route">
          Route: You → {chain.map((h) => h.name).join(" → ")} → {name}. VNC runs inside the SSH
          connection (encrypted); the host and port above are as seen from{" "}
          {chain[chain.length - 1]?.name}.
        </p>
      ) : tunnel ? (
        <p className="text-muted-foreground text-xs">
          Pick a saved SSH session that can reach the VNC server; NexTerm tunnels VNC through it.
        </p>
      ) : chain.length > 0 ? (
        <p className="text-muted-foreground text-xs" data-testid="jump-route">
          Route: You → {chain.map((h) => h.name).join(" → ")} → {name}. Each jump host logs in with
          its own saved credential (or the SSH agent) and its own host-key check.
        </p>
      ) : (
        <p className="text-muted-foreground text-xs">
          For servers you can only reach through a bastion. Pick a saved SSH session; it can have a
          jump host of its own (up to {MAX_JUMP_HOPS}).
        </p>
      )}
    </div>
  );
}
