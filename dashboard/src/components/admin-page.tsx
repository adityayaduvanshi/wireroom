import {
  ArrowLeftIcon,
  DatabaseIcon,
  PlayIcon,
  RotateCcwIcon,
  SaveIcon,
  TriangleAlertIcon,
} from "lucide-react"
import { useState } from "react"
import { toast } from "sonner"

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { ThemeToggle } from "@/components/theme-toggle"
import { Badge } from "@/components/ui/badge"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldGroup,
  FieldLabel,
  FieldTitle,
} from "@/components/ui/field"
import {
  Progress,
  ProgressLabel,
  ProgressValue,
} from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { Slider } from "@/components/ui/slider"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  useAdminView,
  useRetentionPreview,
  useRunRetention,
  useSaveRetention,
} from "@/hooks/use-admin"
import {
  AdminError,
  type AdminView,
  type Preview,
  type RetentionSettings,
  type TargetView,
  runRemoved,
} from "@/lib/admin"
import { ADMIN_URL } from "@/lib/config"
import { formatCount, timeAgo } from "@/lib/format"
import {
  type Keep,
  QUOTA_CHOICES,
  formatBytes,
  formatKeep,
  keepSteps,
  stepIndex,
} from "@/lib/retention"

function same(a: RetentionSettings | undefined, b: RetentionSettings | null) {
  return b === null || JSON.stringify(a) === JSON.stringify(b)
}

function errorText(e: unknown): string {
  if (e instanceof AdminError && e.issues.length > 0) {
    return e.issues.map((i) => `${i.field}: ${i.problem}`).join("; ")
  }
  return e instanceof Error ? e.message : String(e)
}

/**
 * `/admin`: data-retention settings for the operator. Talks to the loopback-only admin API, so
 * it works in a browser on the machine running Wireroom.
 */
export function AdminPage() {
  const view = useAdminView()
  const [draft, setDraft] = useState<RetentionSettings | null>(null)
  const saved = view.data?.settings
  const current = draft ?? saved
  const dirty = !same(saved, draft)
  const preview = useRetentionPreview(current)
  const save = useSaveRetention()
  const run = useRunRetention()
  const [confirming, setConfirming] = useState(false)

  const edit = (change: (s: RetentionSettings) => RetentionSettings) => {
    if (current) setDraft(change(structuredClone(current)))
  }

  return (
    <div className="mx-auto flex min-h-svh max-w-6xl flex-col gap-4 p-4">
      <header className="flex flex-wrap items-center gap-3">
        <a
          href="/"
          className={buttonVariants({ variant: "ghost", size: "sm" })}
        >
          <ArrowLeftIcon data-icon="inline-start" />
          Dashboard
        </a>
        <h1 className="text-lg font-semibold">Data retention</h1>
        <Badge variant="outline">Admin · this machine only</Badge>
        <div className="ml-auto flex flex-wrap items-center gap-2">
          <ThemeToggle />
          <Button
            variant="outline"
            size="sm"
            disabled={!view.data || run.isPending}
            onClick={() =>
              run.mutate(undefined, {
                onSuccess: (r) =>
                  toast.success(
                    r.error
                      ? `Run finished with an error: ${r.error}`
                      : `Run finished: ${formatCount(runRemoved(r))} rows deleted`
                  ),
                onError: (e) => toast.error(errorText(e)),
              })
            }
          >
            {run.isPending ? (
              <Spinner data-icon="inline-start" />
            ) : (
              <PlayIcon data-icon="inline-start" />
            )}
            Run now
          </Button>
        </div>
      </header>

      {view.isError ? (
        <Alert variant="destructive">
          <TriangleAlertIcon />
          <AlertTitle>Admin API not reachable</AlertTitle>
          <AlertDescription>
            {errorText(view.error)}. The admin API runs in wireroom-intel-worker
            and answers only on the machine running Wireroom ({ADMIN_URL}). Open
            this page in a browser on that machine.
          </AlertDescription>
        </Alert>
      ) : !view.data || !current ? (
        <div className="flex flex-col gap-4">
          <Skeleton className="h-40 w-full" />
          <Skeleton className="h-96 w-full" />
        </div>
      ) : (
        <>
          <StorageCard view={view.data} preview={preview.data} />
          <Card>
            <CardHeader>
              <CardTitle>Retention</CardTitle>
              <CardDescription>
                How long each kind of data is kept. Changes apply on the next
                run (every few minutes) or when you press Run now.
              </CardDescription>
              <CardAction className="flex gap-2">
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={!dirty}
                  onClick={() => setDraft(null)}
                >
                  <RotateCcwIcon data-icon="inline-start" />
                  Discard
                </Button>
                <Button
                  size="sm"
                  disabled={!dirty || save.isPending}
                  onClick={() => setConfirming(true)}
                >
                  <SaveIcon data-icon="inline-start" />
                  Save…
                </Button>
              </CardAction>
            </CardHeader>
            <CardContent className="flex flex-col gap-6">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm text-muted-foreground">Presets</span>
                {view.data.presets.map((p) => (
                  <Button
                    key={p.id}
                    variant="outline"
                    size="sm"
                    title={p.description}
                    onClick={() =>
                      edit((s) => ({ ...s, policies: { ...p.policies } }))
                    }
                  >
                    {p.name}
                  </Button>
                ))}
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() =>
                    edit((s) => ({
                      ...s,
                      policies: { ...view.data.defaults.policies },
                    }))
                  }
                >
                  Config defaults
                </Button>
              </div>
              <FieldGroup>
                {view.data.targets.map((t) => (
                  <TargetRow
                    key={t.target}
                    target={t}
                    keep={current.policies[t.target]}
                    effective={preview.data?.targets.find(
                      (p) => p.target === t.target
                    )}
                    onChange={(keep) =>
                      edit((s) => ({
                        ...s,
                        policies: { ...s.policies, [t.target]: keep },
                      }))
                    }
                  />
                ))}
              </FieldGroup>
              <SafetyFields settings={current} edit={edit} />
            </CardContent>
          </Card>
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            <RunsCard view={view.data} />
            <ChangesCard view={view.data} />
          </div>
        </>
      )}

      <Dialog open={confirming} onOpenChange={setConfirming}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Save retention settings?</DialogTitle>
            <DialogDescription>
              Deleted data cannot be recovered. At the next run:
            </DialogDescription>
          </DialogHeader>
          <ConfirmSummary preview={preview.data} view={view.data} />
          <DialogFooter>
            <DialogClose render={<Button variant="outline" />}>
              Cancel
            </DialogClose>
            <Button
              disabled={!draft || save.isPending}
              onClick={() => {
                if (!draft) return
                save.mutate(draft, {
                  onSuccess: () => {
                    setDraft(null)
                    setConfirming(false)
                    toast.success("Retention settings saved")
                  },
                  onError: (e) => toast.error(errorText(e)),
                })
              }}
            >
              {save.isPending && <Spinner data-icon="inline-start" />}
              Save
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  )
}

function StorageCard({
  view,
  preview,
}: {
  view: AdminView
  preview: Preview | undefined
}) {
  const { db_bytes, quota_bytes, used_pct, tables } = view.storage
  const growth = view.targets.reduce((s, t) => s + t.growth_bytes_per_day, 0)
  // Only when the projected size exceeds the quota does the database ever fill it.
  const overQuota =
    quota_bytes !== null && preview !== undefined
      ? preview.projected_bytes > quota_bytes
      : null
  const daysLeft =
    quota_bytes !== null && overQuota && growth > 0
      ? Math.max(0, (quota_bytes - db_bytes) / growth)
      : null
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <DatabaseIcon />
          Storage
        </CardTitle>
        <CardDescription>
          PostgreSQL database size (what hosted plans count against their
          quota).
        </CardDescription>
        {view.pressure && (
          <CardAction>
            <Badge variant="destructive">Storage pressure</Badge>
          </CardAction>
        )}
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {quota_bytes !== null ? (
          <Progress value={Math.min(100, used_pct ?? 0)}>
            <ProgressLabel>
              {formatBytes(db_bytes)} of {formatBytes(quota_bytes)}
            </ProgressLabel>
            <ProgressValue>{() => `${used_pct ?? 0}%`}</ProgressValue>
          </Progress>
        ) : (
          <p className="text-2xl font-semibold tabular-nums">
            {formatBytes(db_bytes)}
          </p>
        )}
        {view.pressure && (
          <Alert variant="destructive">
            <TriangleAlertIcon />
            <AlertTitle>
              Above {view.settings.pressure_pct}% of the quota
            </AlertTitle>
            <AlertDescription>
              News, flights, events and quote ticks are kept half as long until
              the database is below the threshold. Postgres reuses freed space
              for new rows rather than shrinking its files, so the size stops
              growing before it goes down.
            </AlertDescription>
          </Alert>
        )}
        <div className="grid gap-4 text-sm sm:grid-cols-3">
          <Stat label="Growth" value={`${formatBytes(growth)} / day`} />
          <Stat
            label="Projected size"
            value={preview ? `≈ ${formatBytes(preview.projected_bytes)}` : "…"}
            hint={
              preview?.unbounded.length
                ? `with a year's growth of what is kept forever (${preview.unbounded.join(", ")})`
                : "once the retention times are in force"
            }
          />
          <Stat
            label="Quota reached in"
            value={
              overQuota === false
                ? "not at these settings"
                : daysLeft === null
                  ? "—"
                  : daysLeft < 1
                    ? "under a day"
                    : `≈ ${Math.floor(daysLeft)} days`
            }
          />
        </div>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Largest tables</TableHead>
              <TableHead className="text-right">Size</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {tables.slice(0, 8).map((t) => (
              <TableRow key={t.name}>
                <TableCell className="font-mono text-xs">{t.name}</TableCell>
                <TableCell className="text-right tabular-nums">
                  {formatBytes(t.bytes)}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </CardContent>
    </Card>
  )
}

function Stat({
  label,
  value,
  hint,
}: {
  label: string
  value: string
  hint?: string
}) {
  return (
    <div className="flex flex-col gap-1">
      <span className="text-muted-foreground">{label}</span>
      <span className="text-base font-medium tabular-nums">{value}</span>
      {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
    </div>
  )
}

function TargetRow({
  target,
  keep,
  effective,
  onChange,
}: {
  target: TargetView
  keep: Keep
  effective: Preview["targets"][number] | undefined
  onChange: (keep: Keep) => void
}) {
  const steps = keepSteps(target.bounds, keep)
  const index = stepIndex(steps, keep)
  const shortened =
    effective !== undefined && effective.keep_secs !== keep
      ? effective.keep_secs
      : undefined
  const id = `keep-${target.target}`
  return (
    <Field>
      <div className="flex flex-wrap items-baseline gap-2">
        <FieldLabel htmlFor={id}>{target.label}</FieldLabel>
        <Badge variant="secondary">{formatKeep(keep)}</Badge>
        {shortened !== undefined && (
          <Badge variant="destructive">
            {formatKeep(shortened)} under pressure
          </Badge>
        )}
        <span className="ml-auto text-xs text-muted-foreground tabular-nums">
          {formatCount(target.rows)} rows · {formatBytes(target.bytes)}
        </span>
      </div>
      <Slider
        id={id}
        aria-label={`${target.label} retention`}
        min={0}
        max={steps.length - 1}
        step={1}
        value={[index]}
        onValueChange={(value) => {
          const i = Array.isArray(value) ? value[0] : value
          onChange(steps[i] ?? null)
        }}
      />
      <FieldDescription>
        {target.description}
        {effective && effective.expired_rows > 0 && (
          <>
            {" "}
            <strong>
              Next run deletes {formatCount(effective.expired_rows)} rows (≈{" "}
              {formatBytes(effective.expired_bytes)}).
            </strong>
          </>
        )}
        {effective?.steady_state_bytes != null && (
          <> Settles at ≈ {formatBytes(effective.steady_state_bytes)}.</>
        )}
      </FieldDescription>
    </Field>
  )
}

function SafetyFields({
  settings,
  edit,
}: {
  settings: RetentionSettings
  edit: (change: (s: RetentionSettings) => RetentionSettings) => void
}) {
  const quota =
    QUOTA_CHOICES.find((q) => q.bytes === settings.quota_bytes) ??
    QUOTA_CHOICES[0]
  return (
    <FieldGroup>
      <Field>
        <FieldTitle>Storage quota</FieldTitle>
        <ToggleGroup
          aria-label="Storage quota"
          className="flex-wrap"
          size="sm"
          variant="outline"
          value={[quota.label]}
          onValueChange={(value) => {
            const choice = QUOTA_CHOICES.find((q) => q.label === value[0])
            if (choice) edit((s) => ({ ...s, quota_bytes: choice.bytes }))
          }}
        >
          {QUOTA_CHOICES.map((q) => (
            <ToggleGroupItem key={q.label} value={q.label}>
              {q.label}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
        <FieldDescription>
          With a quota, retention is halved automatically once the database
          passes the threshold below.
        </FieldDescription>
      </Field>
      <Field data-disabled={settings.quota_bytes === null || undefined}>
        <FieldLabel htmlFor="pressure-pct">
          Pressure threshold: {settings.pressure_pct}% of the quota
        </FieldLabel>
        <Slider
          id="pressure-pct"
          aria-label="Pressure threshold"
          min={50}
          max={99}
          step={1}
          disabled={settings.quota_bytes === null}
          value={[settings.pressure_pct]}
          onValueChange={(value) => {
            const v = Array.isArray(value) ? value[0] : value
            edit((s) => ({ ...s, pressure_pct: v }))
          }}
        />
      </Field>
      <Field orientation="horizontal">
        <Switch
          id="paused"
          checked={settings.paused}
          onCheckedChange={(checked) =>
            edit((s) => ({ ...s, paused: checked }))
          }
        />
        <FieldContent>
          <FieldLabel htmlFor="paused">Pause deletion</FieldLabel>
          <FieldDescription>
            Nothing is deleted while paused; daily counters are still kept.
          </FieldDescription>
        </FieldContent>
      </Field>
    </FieldGroup>
  )
}

function ConfirmSummary({
  preview,
  view,
}: {
  preview: Preview | undefined
  view: AdminView | undefined
}) {
  if (!preview || !view) return <Skeleton className="h-24 w-full" />
  if (preview.paused) {
    return <p className="text-sm">Deletion is paused: nothing is deleted.</p>
  }
  const rows = preview.targets.filter((t) => t.expired_rows > 0)
  if (rows.length === 0) {
    return <p className="text-sm">Nothing is old enough to be deleted yet.</p>
  }
  const label = (target: string) =>
    view.targets.find((t) => t.target === target)?.label ?? target
  return (
    <Table>
      <TableBody>
        {rows.map((t) => (
          <TableRow key={t.target}>
            <TableCell>{label(t.target)}</TableCell>
            <TableCell className="text-right tabular-nums">
              {formatCount(t.expired_rows)} rows
            </TableCell>
            <TableCell className="text-right text-muted-foreground tabular-nums">
              ≈ {formatBytes(t.expired_bytes)}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  )
}

function RunsCard({ view }: { view: AdminView }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>Recent runs</CardTitle>
      </CardHeader>
      <CardContent>
        {view.runs.length === 0 ? (
          <p className="text-sm text-muted-foreground">No runs yet.</p>
        ) : (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>When</TableHead>
                <TableHead>Trigger</TableHead>
                <TableHead className="text-right">Deleted</TableHead>
                <TableHead>Notes</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {view.runs.map((r) => (
                <TableRow key={r.started_at}>
                  <TableCell>{timeAgo(r.finished_at)}</TableCell>
                  <TableCell>{r.trigger}</TableCell>
                  <TableCell
                    className="text-right tabular-nums"
                    title={Object.entries(r.deleted)
                      .map(([k, v]) => `${k}: ${v}`)
                      .join("\n")}
                  >
                    {formatCount(runRemoved(r))}
                  </TableCell>
                  <TableCell className="flex flex-wrap gap-1">
                    {r.paused && <Badge variant="secondary">paused</Badge>}
                    {r.pressure && (
                      <Badge variant="destructive">pressure</Badge>
                    )}
                    {r.error && (
                      <Badge variant="destructive" title={r.error}>
                        error
                      </Badge>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </CardContent>
    </Card>
  )
}

function ChangesCard({ view }: { view: AdminView }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>Change log</CardTitle>
      </CardHeader>
      <CardContent>
        {view.changes.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            No changes yet: the config defaults are in force.
          </p>
        ) : (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>When</TableHead>
                <TableHead>Setting</TableHead>
                <TableHead>Change</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {view.changes.map((c, i) => (
                <TableRow key={`${c.at}-${i}`}>
                  <TableCell title={c.client ?? undefined}>
                    {timeAgo(c.at)}
                  </TableCell>
                  <TableCell className="font-mono text-xs">{c.field}</TableCell>
                  <TableCell>
                    {c.old_value ?? "—"} → {c.new_value ?? "—"}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </CardContent>
    </Card>
  )
}
