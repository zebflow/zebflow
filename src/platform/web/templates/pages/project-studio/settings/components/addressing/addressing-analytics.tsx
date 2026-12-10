import { useState } from "zeb/react";
import { requestJson } from "@/components/lib/http";
import Button from "@/components/ui/button";
import Checkbox from "@/components/ui/checkbox";
import CommitDialog from "@/components/ui/commit-dialog";
import Input from "@/components/ui/input";

/** The stored table as editable rows. */
function rowsOf(hosts) {
  return Object.entries(hosts ?? {}).map(([domain, tag]) => ({ domain, tag: tag ? String(tag) : "", off: tag === "" }));
}

/**
 * Google Analytics (`docs/contracts/discoverability.md` §1): one table in
 * `zebflow.yaml` (`rwe.analytics`), saved with a commit. The project tag on
 * top, then any public domain with a tag of its own or none. Every page
 * carries the table; the visitor's browser picks by the address it is on, so
 * a domain needs no host here, and test addresses (localhost, *.localhost,
 * .internal) never send. Generated sites pick up a change when rebuilt.
 */
export default function AddressingAnalytics({ data }) {
  const api = String(data?.analytics?.api ?? "");
  const [projectTag, setProjectTag] = useState(String(data?.analytics?.project_tag ?? ""));
  const [rows, setRows] = useState(rowsOf(data?.analytics?.hosts));
  const [commitOpen, setCommitOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [note, setNote] = useState("");

  function change(index, patch) {
    setRows(rows.map((row, i) => (i === index ? { ...row, ...patch } : row)));
  }

  async function save(commitMessage) {
    setCommitOpen(false);
    setSaving(true);
    const hosts = {};
    for (const row of rows) {
      const domain = row.domain.trim().toLowerCase();
      if (domain && (row.off || row.tag.trim())) hosts[domain] = row.off ? "" : row.tag.trim();
    }
    try {
      const resp = await requestJson(api, {
        method: "PUT",
        body: JSON.stringify({ commit_message: commitMessage, data: { analytics: { google: projectTag.trim() || null, hosts } } }),
      });
      const saved = resp?.data?.analytics ?? {};
      setRows(rowsOf(saved.hosts));
      setNote("Saved. Rebuild generated sites to carry the change.");
    } catch (err) {
      setNote(err?.message || String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div>
      <h5 className="text-[0.78rem] font-semibold text-foreground">Google Analytics</h5>
      <p className="mt-1 text-[0.78rem] leading-[1.45] text-muted-foreground">
        Pages send to the project tag on any public address. A domain below can have its own tag, or none. The
        visitor&apos;s browser decides by the address it is on, so this works for any domain, and test addresses
        (localhost, *.localhost, .internal) never send.
      </p>
      <CommitDialog
        open={commitOpen}
        section="rwe"
        defaultMessage="settings(rwe): Google Analytics"
        onConfirm={save}
        onCancel={() => setCommitOpen(false)}
      />
      <form className="mt-2 flex flex-col gap-2" onSubmit={(e) => { e.preventDefault(); setCommitOpen(true); }}>
        <div className="flex flex-wrap items-center gap-2">
          <span className="w-[12rem] text-[0.78rem] text-foreground">Project tag</span>
          <Input
            id="addressing-project-google-tag"
            value={projectTag}
            onChange={(e) => setProjectTag(e.target.value)}
            placeholder="G-XXXXXXXXXX"
            className="w-[14rem] font-mono"
          />
        </div>
        {rows.length ? (
          <ul className="flex flex-col divide-y divide-border border border-border">
            {rows.map((row, index) => (
              <DomainRow key={index} row={row} onChange={(patch) => change(index, patch)} onRemove={() => setRows(rows.filter((_, i) => i !== index))} />
            ))}
          </ul>
        ) : null}
        <div className="flex flex-wrap items-center gap-2">
          <Button type="button" size="sm" variant="ghost" onClick={() => setRows([...rows, { domain: "", tag: "", off: false }])}>Add domain</Button>
          <Button type="submit" size="sm" variant="outline" disabled={saving || !api}>{saving ? "Saving…" : "Save"}</Button>
          {note ? <span className="text-[0.76rem] text-muted-foreground" aria-live="polite">{note}</span> : null}
        </div>
      </form>
    </div>
  );
}

/** One domain: its own tag, empty for the project tag, or no tracking. */
function DomainRow({ row, onChange, onRemove }) {
  return (
    <li className="flex flex-wrap items-center gap-3 px-3 py-2">
      <Input
        value={row.domain}
        onChange={(e) => onChange({ domain: e.target.value })}
        placeholder="lagu.example.com or *.example.org"
        className="w-[12rem] font-mono"
      />
      <Input
        value={row.tag}
        onChange={(e) => onChange({ tag: e.target.value })}
        placeholder="empty = use the project tag"
        className="w-[14rem] font-mono"
        disabled={row.off}
      />
      <Checkbox label="No tracking on this domain" checked={row.off} onChange={(e) => onChange({ off: e.target.checked })} />
      <span className="ml-auto">
        <Button type="button" size="sm" variant="ghost" onClick={onRemove}>Remove</Button>
      </span>
    </li>
  );
}
