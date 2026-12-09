const REPO = "https://github.com/1012905/DeepSeek-Reasonix-rs";

export const COMMUNITY = {
  qqName: "DeepSeek-Reasonix-rs 交流群",
  qqNumber: "1127438296",
  qqJoin: "https://qm.qq.com/q/2aEdbOOLW8",
  douyinName: "做游戏的小鱼",
  douyinId: "22703872788",
  author: "1012905",
  authorUrl: "https://github.com/1012905",
  issues: `${REPO}/issues`,
  discussions: `${REPO}/discussions`,
  contributors: `${REPO}/graphs/contributors`,
} as const;

// GitHub's own rule: alphanumerics and single hyphens, no hyphen at either end, 39 at most.
const LOGIN = /^[A-Za-z0-9](?:[A-Za-z0-9]|-(?=[A-Za-z0-9])){0,38}$/;

export function profileUrl(login: string): string | null {
  return LOGIN.test(login) ? `https://github.com/${login}` : null;
}
