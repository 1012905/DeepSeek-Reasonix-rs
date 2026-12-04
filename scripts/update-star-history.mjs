#!/usr/bin/env node

import { mkdir, writeFile } from 'node:fs/promises';
import { pathToFileURL } from 'node:url';

const API_VERSION = '2026-03-10';

// The chart is comparative: the fork is only meaningful next to the upstream
// it tracks, so both are drawn on one time axis by default.
export const DEFAULT_REPOSITORIES = [
  'esengine/DeepSeek-Reasonix',
  '1012905/DeepSeek-Reasonix-rs',
];
const DEFAULT_REPOSITORY = DEFAULT_REPOSITORIES[0];

export function parseRepositoryList(value) {
  const seen = new Set();
  const repositories = [];
  for (const part of String(value ?? '').split(',')) {
    const repository = part.trim();
    if (!repository) continue;
    if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repository)) {
      throw new Error(`Invalid GitHub repository "${repository}"; expected owner/name`);
    }
    const key = repository.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    repositories.push(repository);
  }
  return repositories;
}

export function parseLinkHeader(value) {
  const links = {};
  for (const part of (value || '').split(',')) {
    const match = part.trim().match(/^<([^>]+)>;\s*rel="([^"]+)"$/);
    if (match) links[match[2]] = match[1];
  }
  return links;
}

async function requestPage(url, token, fetchImpl) {
  const retryable = new Set([429, 500, 502, 503, 504]);
  let lastError;

  for (let attempt = 0; attempt < 4; attempt += 1) {
    let response;
    try {
      response = await fetchImpl(url, {
        headers: {
          Accept: 'application/vnd.github.star+json',
          Authorization: `Bearer ${token}`,
          'User-Agent': 'DeepSeek-Reasonix-star-history-updater',
          'X-GitHub-Api-Version': API_VERSION,
        },
        signal: AbortSignal.timeout(30_000),
      });
    } catch (error) {
      lastError = error;
      if (attempt < 3) {
        await new Promise((resolve) => setTimeout(resolve, 2 ** attempt * 1_000));
        continue;
      }
      break;
    }

    if (response.ok) return response;

    const detail = (await response.text()).trim().slice(0, 300);
    lastError = new Error(`GitHub API returned ${response.status}: ${detail}`);
    if (!retryable.has(response.status) || attempt === 3) break;
    await new Promise((resolve) => setTimeout(resolve, 2 ** attempt * 1_000));
  }

  throw lastError;
}

async function readStargazerPage(response, page) {
  const entries = await response.json();
  if (!Array.isArray(entries)) {
    throw new Error(`GitHub stargazers page ${page} was not an array`);
  }

  return entries.map((entry, index) => {
    if (typeof entry?.starred_at !== 'string') {
      throw new Error(
        `GitHub stargazers page ${page} item ${index + 1} did not include starred_at`,
      );
    }
    return entry.starred_at;
  });
}

export async function fetchAllStargazers({
  repository = DEFAULT_REPOSITORY,
  token,
  fetchImpl = fetch,
}) {
  if (!token) throw new Error('STAR_HISTORY_GITHUB_TOKEN is required');

  const endpoint = new URL(`https://api.github.com/repos/${repository}/stargazers`);
  endpoint.searchParams.set('per_page', '100');
  endpoint.searchParams.set('page', '1');

  const firstResponse = await requestPage(endpoint, token, fetchImpl);
  const links = parseLinkHeader(firstResponse.headers.get('link'));
  const lastPage = links.last
    ? Number.parseInt(new URL(links.last).searchParams.get('page') || '1', 10)
    : 1;

  if (!Number.isInteger(lastPage) || lastPage < 1) {
    throw new Error(`GitHub returned an invalid last page: ${lastPage}`);
  }

  const timestamps = await readStargazerPage(firstResponse, 1);
  for (let page = 2; page <= lastPage; page += 1) {
    endpoint.searchParams.set('page', String(page));
    const response = await requestPage(endpoint, token, fetchImpl);
    timestamps.push(...(await readStargazerPage(response, page)));

    if (page % 50 === 0 || page === lastPage) {
      console.log(`Fetched stargazer page ${page}/${lastPage}`);
    }
  }

  return timestamps;
}

// A repository that nobody has starred yet is a tracked line with no data, not
// a failure: its series is empty and the renderer skips it. The publish step
// still refuses to ship a chart where every repository is empty.
export function buildDailySeries(timestamps, asOf = new Date()) {
  if (timestamps.length === 0) return [];

  const byDay = new Map();
  for (const timestamp of timestamps) {
    const instant = new Date(timestamp);
    if (Number.isNaN(instant.getTime())) {
      throw new Error(`Invalid starred_at timestamp: ${timestamp}`);
    }
    const day = instant.toISOString().slice(0, 10);
    byDay.set(day, (byDay.get(day) || 0) + 1);
  }

  let total = 0;
  const series = [...byDay.entries()]
    .sort(([left], [right]) => left.localeCompare(right))
    .map(([date, count]) => {
      total += count;
      return { date, count: total };
    });

  const today = asOf.toISOString().slice(0, 10);
  if (today > series.at(-1).date) series.push({ date: today, count: total });
  return series;
}

export async function fetchStarHistories({
  repositories,
  token,
  fetchImpl = fetch,
  asOf = new Date(),
  onRepositoryError,
}) {
  const charts = [];
  for (const repository of repositories) {
    try {
      const timestamps = await fetchAllStargazers({ repository, token, fetchImpl });
      const series = buildDailySeries(timestamps, asOf);
      charts.push({ repository, series });
      console.log(
        `  ${repository}: ${timestamps.length.toLocaleString('en-US')} stargazers, ` +
          `${series.length} plotted days`,
      );
    } catch (error) {
      // A repository the token cannot read is reported and left out of the
      // lines, never filled in with an invented series. Without a handler the
      // failure stays fatal so a library caller cannot silently lose a line.
      if (!onRepositoryError) throw error;
      const reason = error instanceof Error ? error.message : String(error);
      charts.push({ repository, series: [], unavailable: reason });
      onRepositoryError(repository, error);
    }
  }
  return charts;
}

function escapeXml(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;');
}

function niceMaximum(value) {
  const magnitude = 10 ** Math.floor(Math.log10(Math.max(1, value)));
  return Math.ceil(value / magnitude) * magnitude;
}

function formatDateTick(timestamp, spanDays) {
  const date = new Date(timestamp);
  return new Intl.DateTimeFormat('en-US', {
    month: 'short',
    ...(spanDays > 365 ? { year: 'numeric' } : { day: 'numeric' }),
    timeZone: 'UTC',
  }).format(date);
}

// Kept flat and redundant rather than recursive: one series per repository,
// fixed order, so a repository keeps its colour across light and dark renders.
const PALETTES = {
  light: {
    background: '#ffffff',
    border: '#d0d7de',
    grid: '#d8dee4',
    muted: '#57606a',
    text: '#24292f',
    series: ['#0969da', '#d29922', '#8250df', '#1a7f37'],
  },
  dark: {
    background: '#0d1117',
    border: '#30363d',
    grid: '#21262d',
    muted: '#8b949e',
    text: '#f0f6fc',
    series: ['#58a6ff', '#f0883e', '#a371f7', '#3fb950'],
  },
};

function normalizeCharts(input, repository) {
  if (!Array.isArray(input)) {
    throw new Error('Star history charts must be an array');
  }
  if (
    input.length > 0 &&
    input.every(
      (entry) =>
        entry && typeof entry.date === 'string' && typeof entry.count === 'number',
    )
  ) {
    return [{ repository: repository || DEFAULT_REPOSITORY, series: input }];
  }
  return input.map((chart, index) => {
    if (!chart || !Array.isArray(chart.series)) {
      throw new Error(`Star history chart ${index + 1} did not include a series array`);
    }
    return {
      ...chart,
      repository: chart.repository || `repository ${index + 1}`,
      series: chart.series,
    };
  });
}

export function renderStarHistorySvg(charts, { repository, theme = 'light' } = {}) {
  const palette = PALETTES[theme] ?? PALETTES.light;
  const allCharts = normalizeCharts(charts, repository);
  const drawn = allCharts.filter((chart) => chart.series.length > 0);
  if (drawn.length === 0) {
    throw new Error('Cannot render an empty star history series');
  }

  const width = 960;
  const height = 480;
  const margin = { top: 78, right: 34, bottom: 62, left: 76 };
  const plotWidth = width - margin.left - margin.right;
  const plotHeight = height - margin.top - margin.bottom;

  // One time axis for every repository: the union of their first and last
  // plotted days, so a shared x position means the same calendar day.
  const firstTime = Math.min(
    ...drawn.map(({ series }) => Date.parse(`${series[0].date}T00:00:00Z`)),
  );
  const lastTime = Math.max(
    ...drawn.map(({ series }) => Date.parse(`${series.at(-1).date}T00:00:00Z`)),
  );
  const timeSpan = Math.max(86_400_000, lastTime - firstTime);
  const spanDays = timeSpan / 86_400_000;
  const yMaximum = niceMaximum(
    Math.max(...drawn.map(({ series }) => series.at(-1).count)),
  );
  const xFor = (timestamp) => margin.left + ((timestamp - firstTime) / timeSpan) * plotWidth;
  const yFor = (count) => margin.top + plotHeight - (count / yMaximum) * plotHeight;

  const yTicks = Array.from({ length: 6 }, (_, index) => {
    const value = (yMaximum / 5) * index;
    const y = yFor(value);
    return `
      <line x1="${margin.left}" y1="${y.toFixed(2)}" x2="${width - margin.right}" y2="${y.toFixed(2)}" stroke="${palette.grid}" stroke-width="1" />
      <text x="${margin.left - 12}" y="${(y + 4).toFixed(2)}" text-anchor="end" fill="${palette.muted}" font-size="12">${Math.round(value).toLocaleString('en-US')}</text>`;
  }).join('');

  const xTicks = Array.from({ length: 6 }, (_, index) => {
    const timestamp = firstTime + (timeSpan * index) / 5;
    const x = xFor(timestamp);
    return `
      <line x1="${x.toFixed(2)}" y1="${margin.top}" x2="${x.toFixed(2)}" y2="${margin.top + plotHeight}" stroke="${palette.grid}" stroke-width="1" />
      <text x="${x.toFixed(2)}" y="${height - 28}" text-anchor="middle" fill="${palette.muted}" font-size="12">${escapeXml(formatDateTick(timestamp, spanDays))}</text>`;
  }).join('');

  const seriesMarks = drawn
    .map(({ series }, index) => {
      const color = palette.series[index % palette.series.length];
      const points = series.map(({ date, count }) => ({
        x: xFor(Date.parse(`${date}T00:00:00Z`)),
        y: yFor(count),
      }));
      const linePath = points
        .map(
          ({ x, y }, pointIndex) =>
            `${pointIndex === 0 ? 'M' : 'L'}${x.toFixed(2)},${y.toFixed(2)}`,
        )
        .join(' ');
      const areaPath = `${linePath} L${points.at(-1).x.toFixed(2)},${(
        margin.top + plotHeight
      ).toFixed(2)} L${points[0].x.toFixed(2)},${(margin.top + plotHeight).toFixed(2)} Z`;
      const lastPoint = points.at(-1);
      return `
    <path class="series-area" d="${areaPath}" fill="${color}" opacity="0.10" />
    <path class="series-line" d="${linePath}" fill="none" stroke="${color}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" />
    <circle class="series-tip" cx="${lastPoint.x.toFixed(2)}" cy="${lastPoint.y.toFixed(2)}" r="5" fill="${color}" stroke="${palette.background}" stroke-width="2" />`;
    })
    .join('');

  const legendRows = drawn
    .map(({ repository: name, series }, index) => {
      const color = palette.series[index % palette.series.length];
      const total = series.at(-1).count;
      return `
      <g transform="translate(0, ${(index * 22).toFixed(2)})">
        <circle cx="0" cy="6" r="5" fill="${color}" />
        <text x="14" y="10" fill="${palette.text}" font-size="13" font-weight="600">${escapeXml(name)}<tspan fill="${palette.muted}" font-weight="400"> · ${total.toLocaleString('en-US')} stars</tspan></text>
      </g>`;
    })
    .join('');

  const title = drawn.length === 1 ? `${drawn[0].repository} Star History` : 'Star History';
  const subtitle =
    drawn.length === 1
      ? escapeXml(drawn[0].repository)
      : `${drawn.length} repositories · ${drawn
          .reduce((sum, { series }) => sum + series.at(-1).count, 0)
          .toLocaleString('en-US')} stars combined`;
  const described = drawn
    .map(
      ({ repository: name, series }) =>
        `${name} (${series.at(-1).count.toLocaleString('en-US')})`,
    )
    .join(', ');
  const missing = allCharts
    .filter((chart) => chart.unavailable)
    .map((chart) => `${chart.repository} (history unavailable)`);
  const description =
    drawn.length === 1 && missing.length === 0
      ? `${drawn[0].series.at(-1).count.toLocaleString('en-US')} current GitHub stargazers through ${drawn[0].series.at(-1).date}.`
      : `GitHub stargazers through ${new Date(lastTime)
          .toISOString()
          .slice(0, 10)}: ${[...(described ? [described] : []), ...missing].join(', ')}.`;

  return `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-labelledby="title description">
  <title id="title">${escapeXml(title)}</title>
  <desc id="description">${escapeXml(description)}</desc>
  <rect width="${width}" height="${height}" rx="12" fill="${palette.background}" stroke="${palette.border}" />
  <text x="${margin.left}" y="37" fill="${palette.text}" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" font-size="22" font-weight="600">Star History</text>
  <text x="${margin.left}" y="60" fill="${palette.muted}" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" font-size="13">${subtitle}</text>
  <g font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif">
    ${yTicks}
    ${xTicks}
    ${seriesMarks}
    <g transform="translate(${width - margin.right - 300}, 20)">
      ${legendRows}
    </g>
    <text x="${width - margin.right}" y="${height - 14}" text-anchor="end" fill="${palette.muted}" font-size="11">Updated automatically from GitHub stargazer history · ${escapeXml(
      new Date(lastTime).toISOString().slice(0, 10),
    )} UTC</text>
  </g>
</svg>
`;
}

export async function main() {
  const requested =
    process.env.STAR_HISTORY_REPOSITORIES ??
    process.env.STAR_HISTORY_REPOSITORY ??
    DEFAULT_REPOSITORIES.join(',');
  const repositories = parseRepositoryList(requested);
  if (repositories.length === 0) {
    throw new Error('At least one repository is required for the Star History chart');
  }

  const outputDirectory = process.env.STAR_HISTORY_OUTPUT_DIR || 'assets/star-history';
  const token = process.env.STAR_HISTORY_GITHUB_TOKEN;

  console.log(`Fetching GitHub stargazer history for ${repositories.join(', ')}`);
  const charts = await fetchStarHistories({
    repositories,
    token,
    onRepositoryError: (repository, error) => {
      console.warn(
        `warning: no stargazer history for ${repository}: ` +
          `${error instanceof Error ? error.message : String(error)}`,
      );
    },
  });
  const stars = charts.reduce((sum, { series }) => sum + (series.at(-1)?.count ?? 0), 0);
  if (stars === 0) {
    throw new Error('None of the requested repositories has a readable star history yet');
  }

  await mkdir(outputDirectory, { recursive: true });
  await Promise.all([
    writeFile(
      `${outputDirectory}/star-history-light.svg`,
      renderStarHistorySvg(charts, { theme: 'light' }),
      'utf8',
    ),
    writeFile(
      `${outputDirectory}/star-history-dark.svg`,
      renderStarHistorySvg(charts, { theme: 'dark' }),
      'utf8',
    ),
  ]);
  console.log(
    `Rendered ${stars.toLocaleString('en-US')} current stargazers across ` +
      `${charts.length} repositories into ${outputDirectory}`,
  );
}

const isMain = process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : error);
    process.exitCode = 1;
  });
}
