import { FileInput, FolderOpen, KeyRound, SquareTerminal, Terminal, Zap } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDialogStore } from "@/stores/dialogs";
import { useFilesStore } from "@/stores/files";
import { useImportDialog } from "@/stores/importDialog";
import { useLocalDialog } from "@/stores/localDialog";
import { useVaultStore } from "@/stores/vault";

interface WelcomePaneProps {
  onQuickConnect: () => void;
}

/** Content of the Home tab. */
export function WelcomePane({ onQuickConnect }: WelcomePaneProps) {
  const initialized = useVaultStore((s) => s.status?.initialized ?? false);
  const openVaultSetup = useDialogStore((s) => s.openVaultSetup);
  const openCredentials = useDialogStore((s) => s.openCredentials);
  const openFiles = useFilesStore((s) => s.openTab);
  const openImport = useImportDialog((s) => s.show);
  const openLocal = useLocalDialog((s) => s.show);
  return (
    <div className="flex h-full items-center justify-center p-8">
      <div className="flex max-w-md flex-col items-center gap-6 text-center">
        <div className="bg-brand/15 text-brand flex size-16 items-center justify-center rounded-2xl">
          <Terminal className="size-8" />
        </div>
        <div className="space-y-2">
          <h1 className="text-2xl font-semibold tracking-tight">Welcome to NexTerm</h1>
          <p className="text-muted-foreground text-sm">
            A fast, open-source terminal for SSH, Telnet, serial and local shells, VNC and RDP, with
            SFTP and an encrypted credential vault.
          </p>
        </div>
        <div className="flex gap-2">
          <Button onClick={onQuickConnect}>
            <Zap /> Quick connect
          </Button>
          <Button variant="outline" onClick={openLocal}>
            <SquareTerminal /> Local terminal
          </Button>
          <Button
            variant="outline"
            onClick={() => {
              openFiles();
            }}
          >
            <FolderOpen /> File manager
          </Button>
          <Button variant="outline" onClick={initialized ? openCredentials : openVaultSetup}>
            <KeyRound /> {initialized ? "Credentials" : "Set up vault"}
          </Button>
        </div>
        <Button variant="link" size="sm" className="-mt-3" onClick={openImport}>
          <FileInput /> Import sessions from MobaXterm or PuTTY
        </Button>
        <p className="text-muted-foreground/70 text-xs">
          Tip: double-click a saved session to connect. Link a saved password or key in the
          session&apos;s Login settings to skip typing it. Right-click a session → Open in file
          manager to browse its files.
        </p>
      </div>
    </div>
  );
}
