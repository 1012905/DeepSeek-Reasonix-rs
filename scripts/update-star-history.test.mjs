import assert from 'node:assert/strict';
import test from 'node:test';

import {
  DEFAULT_REPOSITORIES,
  buildDailySeries,
  fetchAllStargazers,
  fetchStarHistories,
  parseLinkHeader,
  parseRepositoryList,
  renderStarHistorySvg,
} from './update-star-history.mjs';

test('parseLinkHeader extracts pagination relationships', () => {
  assert.deepEqual(
    parseLinkHeader(
      '<https://api.github.com/example?page=2>; rel="next", <https://api.github.com/example?page=4>; rel="last"',
    ),
    {
      next: 'https://api.github.com/example?page=2',
      last: 'https://api.github.com/example?page=4',
    },
  );
});

test('fetchAllStargazers follows every page and requests starred_at timestamps', async () => {
  const requests = [];
  const fakeFetch = async (url, options) => {
    requests.push({ url: String(url), headers: options.headers });
    const page = new URL(url).searchParams.get('page');
    const body =
      page === '1'
        ? [{ starred_at: '2026-07-19T01:00:00Z' }]
        : [{ starred_at: '2026-07-20T01:00:00Z' }];
    return new Response(JSON.stringify(body), {
      headers:
        page === '1'
          ? {
              link: '<https://api.github.com/repos/example/repo/stargazers?per_page=100&page=2>; rel="next", <https://api.github.com/repos/example/repo/stargazers?per_page=100&page=2>; rel="last"',
            }
          : {},
      status: 200,
    });
  };

  assert.deepEqual(
    await fetchAllStargazers({
      repository: 'example/repo',
      token: 'fake-token',
      fetchImpl: fakeFetch,
    }),
    ['2026-07-19T01:00:00Z', '2026-07-20T01:00:00Z'],
  );
  assert.equal(requests.length, 2);
  assert.equal(requests[0].headers.Accept, 'application/vnd.github.star+json');
  assert.equal(requests[0].headers.Authorization, 'Bearer fake-token');
});

test('fetchAllStargazers does not retry permission failures', async () => {
  let requests = 0;
  const fakeFetch = async () => {
    requests += 1;
    return new Response('{"message":"Forbidden"}', { status: 403 });
  };

  await assert.rejects(
    fetchAllStargazers({
      repository: 'example/repo',
      token: 'fake-token',
      fetchImpl: fakeFetch,
    }),
    /GitHub API returned 403/,
  );
  assert.equal(requests, 1);
});

test('buildDailySeries aggregates days and extends the line to the current date', () => {
  assert.deepEqual(
    buildDailySeries(
      [
        '2026-07-19T01:00:00Z',
        '2026-07-19T18:00:00Z',
        '2026-07-20T01:00:00Z',
      ],
      new Date('2026-07-21T12:00:00Z'),
    ),
    [
      { date: '2026-07-19', count: 2 },
      { date: '2026-07-20', count: 3 },
      { date: '2026-07-21', count: 3 },
    ],
  );
});

test('renderStarHistorySvg produces stable accessible light and dark charts', () => {
  const series = [
    { date: '2026-07-19', count: 1 },
    { date: '2026-07-21', count: 3 },
  ];
  const light = renderStarHistorySvg(series, { repository: 'example/repo', theme: 'light' });
  const dark = renderStarHistorySvg(series, { repository: 'example/repo', theme: 'dark' });

  assert.match(light, /<title id="title">example\/repo Star History<\/title>/);
  assert.match(light, /3 stars/);
  assert.match(light, /#ffffff/);
  assert.match(dark, /#0d1117/);
  assert.doesNotMatch(light, /NaN|undefined/);
});

test('parseRepositoryList trims, dedupes and validates owner/name entries', () => {
  assert.deepEqual(parseRepositoryList(' esengine/DeepSeek-Reasonix , 1012905/DeepSeek-Reasonix-rs ,,esengine/deepseek-reasonix'), [
    'esengine/DeepSeek-Reasonix',
    '1012905/DeepSeek-Reasonix-rs',
  ]);
  assert.deepEqual(parseRepositoryList(''), []);
  assert.throws(() => parseRepositoryList('not-a-repository'), /Invalid GitHub repository/);
});

test('DEFAULT_REPOSITORIES charts the upstream and this repository', () => {
  assert.deepEqual(DEFAULT_REPOSITORIES, [
    'esengine/DeepSeek-Reasonix',
    '1012905/DeepSeek-Reasonix-rs',
  ]);
});

test('buildDailySeries returns an empty series when a repository has no stargazers', () => {
  assert.deepEqual(buildDailySeries([], new Date('2026-07-21T00:00:00Z')), []);
});

test('fetchStarHistories keeps a repository with no stargazers without failing', async () => {
  const fakeFetch = async (url) => {
    const repository = new URL(url).pathname.split('/').slice(2, 4).join('/');
    const body =
      repository === 'example/fresh'
        ? []
        : [
            { starred_at: '2026-07-19T01:00:00Z' },
            { starred_at: '2026-07-21T01:00:00Z' },
          ];
    return new Response(JSON.stringify(body), { status: 200 });
  };

  const charts = await fetchStarHistories({
    repositories: ['example/upstream', 'example/fresh'],
    token: 'fake-token',
    fetchImpl: fakeFetch,
    asOf: new Date('2026-07-21T12:00:00Z'),
  });

  assert.deepEqual(charts, [
    {
      repository: 'example/upstream',
      series: [
        { date: '2026-07-19', count: 1 },
        { date: '2026-07-21', count: 2 },
      ],
    },
    { repository: 'example/fresh', series: [] },
  ]);
});

test('renderStarHistorySvg draws one line, one legend row and one colour per repository', () => {
  const charts = [
    {
      repository: 'example/upstream',
      series: [
        { date: '2026-07-19', count: 1 },
        { date: '2026-07-21', count: 3 },
      ],
    },
    {
      repository: 'example/fork',
      series: [
        { date: '2026-07-20', count: 2 },
        { date: '2026-07-21', count: 2 },
      ],
    },
  ];
  const light = renderStarHistorySvg(charts, { theme: 'light' });

  assert.match(light, /<title id="title">Star History<\/title>/);
  const lines = [
    ...light.matchAll(
      /class="series-line" d="M([\d.]+),[\d.]+[^"]*" fill="none" stroke="(#[0-9a-f]{6})"/g,
    ),
  ];
  assert.equal(lines.length, 2, 'one line path per repository');
  assert.notEqual(lines[0][2], lines[1][2], 'repositories keep distinct colours');
  assert.equal(light.match(/class="series-tip"/g).length, 2, 'one endpoint dot per repository');

  // The union time axis starts at the earliest first day, so the fork's first
  // point sits to the right of the upstream's first point.
  assert.ok(Number(lines[1][1]) > Number(lines[0][1]));

  assert.match(light, /example\/upstream/);
  assert.match(light, /example\/fork/);
  assert.match(light, /3 stars/);
  assert.match(light, /2 stars/);
  assert.doesNotMatch(light, /NaN|undefined/);
});

test('renderStarHistorySvg tolerates a tracked repository with no stargazers', () => {
  const svg = renderStarHistorySvg(
    [
      {
        repository: 'example/upstream',
        series: [{ date: '2026-07-19', count: 1 }],
      },
      { repository: 'example/fresh', series: [] },
    ],
    { theme: 'dark' },
  );

  assert.equal(svg.match(/class="series-line"/g).length, 1);
  assert.doesNotMatch(svg, /example\/fresh/);
  assert.doesNotMatch(svg, /NaN|undefined/);
});

test('fetchStarHistories reports an unreadable repository instead of inventing a series', async () => {
  const warnings = [];
  const fakeFetch = async (url) => {
    const repository = new URL(url).pathname.split('/').slice(2, 4).join('/');
    if (repository === 'example/locked') {
      return new Response('{"message":"Not Found"}', { status: 404 });
    }
    return new Response(JSON.stringify([{ starred_at: '2026-07-19T01:00:00Z' }]), {
      status: 200,
    });
  };

  const charts = await fetchStarHistories({
    repositories: ['example/upstream', 'example/locked'],
    token: 'fake-token',
    fetchImpl: fakeFetch,
    asOf: new Date('2026-07-19T12:00:00Z'),
    onRepositoryError: (repository, error) => warnings.push({ repository, error }),
  });

  assert.deepEqual(charts[0], {
    repository: 'example/upstream',
    series: [{ date: '2026-07-19', count: 1 }],
  });
  assert.equal(charts[1].repository, 'example/locked');
  assert.deepEqual(charts[1].series, []);
  assert.match(charts[1].unavailable, /GitHub API returned 404/);
  assert.equal(warnings.length, 1);
  assert.equal(warnings[0].repository, 'example/locked');
});

test('fetchStarHistories still fails loudly without an error handler', async () => {
  const fakeFetch = async () => new Response('{"message":"Not Found"}', { status: 404 });

  await assert.rejects(
    fetchStarHistories({
      repositories: ['example/locked'],
      token: 'fake-token',
      fetchImpl: fakeFetch,
    }),
    /GitHub API returned 404/,
  );
});

test('renderStarHistorySvg records an unreadable repository in its description', () => {
  const svg = renderStarHistorySvg(
    [
      {
        repository: 'example/upstream',
        series: [{ date: '2026-07-19', count: 1 }],
      },
      {
        repository: 'example/locked',
        series: [],
        unavailable: 'GitHub API returned 404',
      },
    ],
    { theme: 'light' },
  );

  assert.equal(svg.match(/class="series-line"/g).length, 1);
  assert.match(svg, /example\/locked \(history unavailable\)/);
  assert.doesNotMatch(svg, /NaN|undefined/);
});
