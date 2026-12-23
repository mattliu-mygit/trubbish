import { fireEvent, waitFor, within } from "@testing-library/dom";
import { describe, expect, it } from "vitest";
import type { ViewResponse } from "./api.gen";
import { GIB, home, item, items, scanOf, temporary, viewOf } from "./fixtures";
import { localTime } from "./format";
import { renderWithFakeHost } from "./test/host";

/** A fake Trubbish whose `view` answers `views.current`, counting its calls and keeping each
 * keep and unkeep's arguments. */
function trubbish(view: ViewResponse) {
  const fake = { current: view, views: 0, scans: 0, kept: [] as string[][], unkept: [] as string[][] };
  const actions = {
    view: () => (fake.views++, fake.current),
    "scan-now": () => (fake.scans++, "Trubbish is scanning now.\n"),
    keep: (args: string[]) => (fake.kept.push(args), `Trubbish keeps ${args[0]}`),
    unkeep: (args: string[]) => (fake.unkept.push(args), `Trubbish no longer keeps ${args[0]}`),
  };
  return { fake, actions };
}

const row = (container: HTMLElement, name: string) => within(container).getByRole("button", { name: new RegExp(`^${name.replace(/[/.]/g, "\\$&")}`) });

describe("the summary", () => {
  it("shows free and used space and when Trubbish scanned", async () => {
    const { actions } = trubbish(viewOf(scanOf([home, temporary])));
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    expect(summary.textContent).toContain(`358 GiB free · 568 GiB used of 926 GiB · scanned ${localTime("2026-12-23T09:56:24Z")}`);
  });

  it("says when there is no scan yet, and offers Start when Trubbish isn't running", async () => {
    const { actions } = trubbish(viewOf(null, { running: false }));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByText("No scan yet.");
    fireEvent.click(within(container).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(host.calls.some((call) => call.type === "start")).toBe(true));
  });

  it("Scan now asks Trubbish to scan, and is off while a scan runs", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home])));
    const { host, container } = renderWithFakeHost({ actions });
    const button = await within(container).findByRole("button", { name: "Scan now" });
    fireEvent.click(button);
    await waitFor(() => expect(fake.scans).toBe(1));

    fake.current = viewOf(scanOf([home]), { scanning_since: "2026-12-23T10:00:00Z" });
    host.send({ type: "changed", files: ["scanning"] });
    await within(container).findByText(`Scanning since ${localTime("2026-12-23T10:00:00Z")}…`);
    expect(within(container).getByRole("button", { name: "Scan now" })).toBeDisabled();
  });

  it("gives what can be deleted and what to check first, and charts the last 30 days", async () => {
    const line = (at: string, used: number, deletable: number) => ({ at, free: 926 * GIB - used, used, can_be_deleted: deletable, check_first: 0 });
    const history = [line("2026-12-01T06:00:00Z", 550 * GIB, 120 * GIB), line("2026-12-23T09:56:24Z", 568 * GIB, 150 * GIB)];
    const { actions } = trubbish(viewOf(scanOf([home]), { totals: { can_be_deleted: 150 * GIB, check_first: 13.9 * GIB }, history }));
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    expect(summary.textContent).toContain("150 GiB can be deleted · 13.9 GiB to check first");
    expect((await within(summary).findAllByText("Disk use, last 30 days")).length).toBeGreaterThan(0);
    expect(summary.textContent).toContain(`568 GiB used, +18.0 GiB since ${localTime("2026-12-01T06:00:00Z")}.`);
    expect(summary.querySelector("svg")).not.toBeNull();
  });

  it("draws no chart from a single scan", async () => {
    const { actions } = trubbish(viewOf(scanOf([home]), { history: [{ at: "2026-12-23T09:56:24Z", free: GIB, used: GIB, can_be_deleted: 0, check_first: 0 }] }));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Summary" });
    expect(within(container).queryAllByText("Disk use, last 30 days")).toEqual([]);
  });

  it("names the folders it couldn't read and how to let it", async () => {
    const { actions } = trubbish(viewOf(scanOf([home])));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByText(/1 folder is Not readable/);
    expect(container.textContent).toContain("Full Disk Access");
  });
});

describe("the size list", () => {
  it("lists each root open, largest first, with what deleting frees beside the size on disk", async () => {
    const { actions } = trubbish(viewOf(scanOf([home, temporary])));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByText("/home/me");
    const sizes = within(container).getByRole("region", { name: "What uses the disk" });
    const titles = within(sizes)
      .getAllByRole("button")
      .map((button) => button.querySelector(".pt-list-row-title, [class*=title]")?.textContent ?? button.textContent);
    expect(titles.map((title) => title?.split("frees")[0])).toEqual(["/home/me", "repos", "Pictures", "/private/tmp", "worktree"]);
    expect(row(container, "repos").textContent).toContain("frees 2.0 GiB · 2.3 GiB on disk");
    expect(row(container, "Pictures").textContent).toContain("Not readable");
    expect(row(container, "Pictures").textContent).not.toContain("frees");
    expect(row(container, "/home/me")).toHaveAttribute("aria-expanded", "true");
    expect(row(container, "repos")).toHaveAttribute("aria-expanded", "false");
  });

  it("opens a folder to show what's in it, and the smaller items counted in it", async () => {
    const { actions } = trubbish(viewOf(scanOf([home])));
    const { container } = renderWithFakeHost({ actions });
    fireEvent.click(await within(container).findByRole("button", { name: /^repos/ }));
    fireEvent.click(await within(container).findByRole("button", { name: /^app/ }));
    // A pnpm node_modules: its clones take 332 MiB on disk, and deleting it frees 34.5 MiB.
    expect((await within(container).findByRole("button", { name: /^node_modules/ })).textContent).toContain("frees 34.5 MiB · 332.0 MiB on disk · 16,216 files");
    // /home/me holds 68 MiB in files under 100 MiB each beyond repos.
    expect(container.textContent).toContain(`Smaller items, each under 100.0 MiB: frees 68.0 MiB · 70.0 MiB on disk`);
    fireEvent.click(row(container, "repos"));
    await waitFor(() => expect(within(container).queryByRole("button", { name: /^app/ })).toBeNull());
  });

  it("reads the newest scan again when Prompting Time says Trubbish's files changed", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home])));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByText("/home/me");
    const before = fake.views;
    fake.current = viewOf(scanOf([temporary], { space: { total: 926 * GIB, free: 120 * GIB } }));
    host.send({ type: "changed", files: ["scans/2026-12-23T12-00-00Z.json"] });
    await within(container).findByText("/private/tmp");
    expect(fake.views).toBe(before + 1);
    expect(container.textContent).toContain("120 GiB free");
    expect(within(container).queryByText("/home/me")).toBeNull();
  });
});

describe("the items", () => {
  const titles = (container: HTMLElement) =>
    within(within(container).getByRole("region", { name: "Items" }))
      .queryAllByRole("button", { expanded: false })
      .concat(within(within(container).getByRole("region", { name: "Items" })).queryAllByRole("button", { expanded: true }))
      .map((button) => button.textContent ?? "");

  it("shows Can be deleted first, each row with its kind, size, and why", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    const region = await within(container).findByRole("region", { name: "Items" });
    expect(within(region).getByRole("tab", { name: "Can be deleted · 2" })).toHaveAttribute("aria-selected", "true");
    expect(region.textContent).toContain("2 items · frees 170 GiB");
    const rows = titles(container);
    expect(rows).toHaveLength(2);
    expect(rows.find((row) => row.startsWith("/home/me/repos/app/target"))).toContain("Rust build output · frees 150 GiB · Can be deleted: nothing uses it; cargo build makes it again");
    expect(region.textContent).toContain("Docker's items live in Docker's own disk image");
  });

  it("says how much each item grew since yesterday", async () => {
    const since = "2026-12-22T09:50:00Z";
    const changed = [
      item("/home/me/repos/app/target", { private: 150 * GIB, change: { since, was: 132 * GIB } }),
      item("/home/me/repos/new/target", { change: { since, was: null } }),
      item("/home/me/repos/same/target", { change: { since, was: 2 * GIB } }),
    ];
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: changed }))).actions });
    await within(container).findByRole("region", { name: "Items" });
    const rows = titles(container);
    expect(rows.find((row) => row.startsWith("/home/me/repos/app/target"))).toContain("frees 150 GiB · +18.0 GiB since yesterday · Can be deleted");
    expect(rows.find((row) => row.startsWith("/home/me/repos/new/target"))).toContain("not listed yesterday");
    expect(rows.find((row) => row.startsWith("/home/me/repos/same/target"))).not.toContain("yesterday");
  });

  it("counts an item inside another of a view once in the view's total", async () => {
    const nested = [
      item("/home/me/repos/wt", { kind: "git-worktree", private: 10 * GIB, temporary: false, verdict: { is: "check_first" } }),
      item("/home/me/repos/wt/target", { private: 8 * GIB }),
      item("/home/me/repos/wt-old/target", { private: GIB }),
    ];
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: nested }))).actions });
    const region = await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(region).getByRole("tab", { name: "Unused · 3" }));
    await waitFor(() => expect(region.textContent).toContain("3 items · frees 11.0 GiB"));
  });

  it("filters one list by view, so an item can show in several", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    const region = await within(container).findByRole("region", { name: "Items" });
    expect(within(region).getByRole("tab", { name: "Check first · 1" })).toBeInTheDocument();
    expect(within(region).getByRole("tab", { name: "Unused · 3" })).toBeInTheDocument();
    expect(within(region).getByRole("tab", { name: "Temporary · 3" })).toBeInTheDocument();
    fireEvent.click(within(region).getByRole("tab", { name: "Temporary · 3" }));
    await waitFor(() => expect(titles(container)).toHaveLength(3));
    expect(titles(container).find((row) => row.startsWith("/home/me/repos/busy/target"))).toContain("In use: cargo (process 41) works in its project");
    fireEvent.click(within(region).getByRole("tab", { name: "Check first · 1" }));
    await waitFor(() => expect(titles(container)).toHaveLength(1));
    expect(titles(container)[0]).toContain("Check first: nothing uses it; a checkout holds notes and files git doesn't track");
  });

  it("opens a row to its checks, and Keep sends the reason", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    fireEvent.click(await within(container).findByRole("button", { name: /^\/home\/me\/repos\/app\/target/ }));
    const checks = await within(container).findByRole("list", { name: "Checks" });
    expect(checks.textContent).toContain("Unused · last written 5 days ago");
    const keep = within(container).getByRole("button", { name: "Keep" });
    expect(keep).toBeDisabled();
    fireEvent.input(within(container).getByLabelText("Why keep it"), { target: { value: "benchmark baseline" } });
    await waitFor(() => expect(keep).toBeEnabled());
    fireEvent.click(keep);
    await waitFor(() => expect(fake.kept).toEqual([["/home/me/repos/app/target", "--why=benchmark baseline"]]));
  });

  it("sends a Keep reason that starts with a dash as one argument", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    fireEvent.click(await within(container).findByRole("button", { name: /^\/home\/me\/repos\/app\/target/ }));
    fireEvent.input(await within(container).findByLabelText("Why keep it"), { target: { value: "- scratch for PR 12" } });
    const keep = within(container).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(keep).toBeEnabled());
    fireEvent.click(keep);
    await waitFor(() => expect(fake.kept).toEqual([["/home/me/repos/app/target", "--why=- scratch for PR 12"]]));
  });

  it("shows what's in use or kept with why, and Stop keeping takes an item off the Keep list", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    const region = await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(region).getByRole("tab", { name: "In use or kept · 2" }));
    await waitFor(() => expect(titles(container)).toHaveLength(2));
    const kept = titles(container).find((row) => row.startsWith("/private/tmp/review"));
    expect(kept).toContain("Kept: another session reviews here");
    fireEvent.click(within(region).getByRole("button", { name: /^\/private\/tmp\/review/ }));
    fireEvent.click(await within(region).findByRole("button", { name: "Stop keeping" }));
    await waitFor(() => expect(fake.unkept).toEqual([["/private/tmp/review"]]));
  });
});
