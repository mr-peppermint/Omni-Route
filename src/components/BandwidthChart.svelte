<script lang="ts">
  import { lang, t } from "../lib/i18n.svelte";
  // Time-series chart (§6.5): uPlot stacked area, with one layer per link
  // in its colour and the total line overlaid. Visible window: 60 s (default)
  // or 300 s, with a 300 s buffer.

  import uPlot from "uplot";
  import "uplot/dist/uPlot.min.css";
  import type { LinkStats } from "../lib/ipc";
  import { onDestroy } from "svelte";

  let { links, totalMbps, ts }: { links: LinkStats[]; totalMbps: number; ts: number } = $props();

  const BUFFER_SECONDS = 300;
  const MAX_SAMPLES = BUFFER_SECONDS * 4; // 4Hz

  type Sample = { ts: number; total: number; byKey: Map<string, number> };
  let history: Sample[] = [];
  let knownKeys: string[] = [];
  let knownColors = new Map<string, string>();

  let windowSeconds = $state(60);
  let containerEl: HTMLDivElement;
  let plot: uPlot | null = null;
  let lastTs = 0;

  $effect(() => {
    // Dipendenza esplicita su ts: ogni nuovo snapshot spinge un campione.
    if (ts === lastTs) return;
    lastTs = ts;

    const byKey = new Map<string, number>();
    for (const l of links) {
      if (l.state === "disabled" || l.state === "offline") continue;
      byKey.set(l.key, l.mbps);
      if (!knownKeys.includes(l.key)) knownKeys.push(l.key);
      knownColors.set(l.key, l.color);
    }
    history.push({ ts: ts / 1000, total: totalMbps, byKey });
    if (history.length > MAX_SAMPLES) history.shift();

    render();
  });

  function buildSeries() {
    const xs = history.map((s) => s.ts);
    const stacked: number[][] = [];
    let cumulative = new Array(history.length).fill(0);
    for (const key of knownKeys) {
      const layer = history.map((s, i) => {
        cumulative[i] += s.byKey.get(key) ?? 0;
        return cumulative[i];
      });
      stacked.push(layer);
    }
    const totalLine = history.map((s) => s.total);
    return { xs, stacked, totalLine };
  }

  function render() {
    if (!containerEl) return;
    const { xs, stacked, totalLine } = buildSeries();
    const data: uPlot.AlignedData = [xs, ...stacked, totalLine] as uPlot.AlignedData;

    if (!plot) {
      const series: uPlot.Series[] = [
        {},
        ...knownKeys.map((key) => ({
          label: key,
          stroke: knownColors.get(key) ?? "#888",
          fill: (knownColors.get(key) ?? "#888") + "55",
          width: 1,
          points: { show: false },
        })),
        {
          label: t("Total"),
          stroke: "var(--text)",
          width: 1.5,
          points: { show: false },
        },
      ];
      plot = new uPlot(
        {
          width: containerEl.clientWidth || 640,
          height: 140,
          series,
          scales: { x: { time: false } },
          axes: [
            { stroke: "var(--text-muted)", grid: { stroke: "var(--border)" } },
            { stroke: "var(--text-muted)", grid: { stroke: "var(--border)" } },
          ],
          legend: { show: false },
        },
        data,
        containerEl,
      );
    } else {
      // The number of series can grow when a new link appears. uPlot does
      // not support adding series dynamically, so recreate the plot in that
      // case. This is rare: it happens only when a new link is first detected,
      // not on every sample.
      if (plot.series.length !== data.length) {
        plot.destroy();
        plot = null;
        render();
        return;
      }
      const from = xs.length > 0 ? xs[xs.length - 1] - windowSeconds : 0;
      plot.setData(data);
      plot.setScale("x", { min: from, max: xs[xs.length - 1] ?? windowSeconds });
    }
  }

  function setWindow(seconds: number) {
    windowSeconds = seconds;
    render();
  }

  onDestroy(() => plot?.destroy());
</script>

<div class="chart-wrap">
  <div class="selector">
    <button type="button" class:active={windowSeconds === 60} onclick={() => setWindow(60)}>1 min</button>
    <button type="button" class:active={windowSeconds === 300} onclick={() => setWindow(300)}>5 min</button>
  </div>
  <div bind:this={containerEl} class="chart"></div>
</div>

<style>
  .chart-wrap {
    width: 100%;
  }

  .chart {
    width: 100%;
  }

  .selector {
    display: flex;
    gap: 0.4rem;
    justify-content: flex-end;
    margin-bottom: 0.3rem;
  }

  .selector button {
    background: transparent;
    border: 1px solid var(--border);
    color: var(--text-muted);
    border-radius: 6px;
    padding: 0.15rem 0.5rem;
    font-size: 0.8rem;
    cursor: pointer;
  }

  .selector button.active {
    color: var(--text);
    border-color: var(--accent);
  }
</style>
