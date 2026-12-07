import { spawn } from 'node:child_process';
import { timingSafeEqual } from 'node:crypto';
import { createServer, type ServerResponse } from 'node:http';
import { CliError } from '../../shared/errors.js';

export const DEFAULT_OAUTH_REDIRECT_URI = 'http://127.0.0.1:49191/oauth/callback';
export const OAUTH_LOGIN_TIMEOUT_MAX_MS = 5 * 60 * 1000;

const CALLBACK_PATH = '/oauth/callback';
const STATE_PATTERN = /^[A-Za-z0-9_-]{32,128}$/u;
const OAUTH_ERROR_PATTERN = /^[a-z][a-z0-9_]{0,63}$/u;

export const OAUTH_CALLBACK_LOCALES = ['zh-CN', 'en-US', 'de-DE', 'fr-FR'] as const;
export type OAuthCallbackLocale = (typeof OAUTH_CALLBACK_LOCALES)[number];
export type OAuthCallbackPageKind =
  'complete' | 'state_mismatch' | 'denied' | 'code_missing' | 'not_found';

const DEFAULT_CALLBACK_LOCALE: OAuthCallbackLocale = 'en-US';
const ACCEPT_LANGUAGE_MAX_LENGTH = 512;
const PRIMARY_LANGUAGE_LOCALE = new Map<string, OAuthCallbackLocale>([
  ['zh', 'zh-CN'],
  ['en', 'en-US'],
  ['de', 'de-DE'],
  ['fr', 'fr-FR'],
]);

type CallbackPageCopy = {
  title: string;
  heading: string;
  summaryTitle: string;
  summaryBody: string;
  noteTitle: string;
  noteBody: string;
  noteCommand?: string;
};

type LocaleCatalog = {
  shortLabel: string;
  nativeLabel: string;
  brand: string;
  switcherLabel: string;
  pages: Record<OAuthCallbackPageKind, CallbackPageCopy>;
};

const CALLBACK_COPY: Record<OAuthCallbackLocale, LocaleCatalog> = {
  'en-US': {
    shortLabel: 'EN',
    nativeLabel: 'English',
    brand: 'TianGong LCA CLI',
    switcherLabel: 'Language',
    pages: {
      complete: {
        title: 'Authorization complete - TianGong LCA CLI',
        heading: 'Authorization complete',
        summaryTitle: 'Connection approved',
        summaryBody: 'You can close this window and return to the CLI.',
        noteTitle: 'Finish sign-in in your terminal',
        noteBody:
          'The CLI is verifying your session. You can revoke this connection later from Account → Connected apps.',
      },
      denied: {
        title: 'Authorization was not completed - TianGong LCA CLI',
        heading: 'Authorization was not completed',
        summaryTitle: 'Sign-in cancelled or denied',
        summaryBody:
          'The authorization request was not approved, so no local CLI session was created.',
        noteTitle: 'Need to try again?',
        noteBody:
          'Close this window, return to your terminal, and run this command to start a new login:',
        noteCommand: 'tiangong-lca auth login',
      },
      state_mismatch: {
        title: 'OAuth state mismatch - TianGong LCA CLI',
        heading: 'OAuth state mismatch',
        summaryTitle: 'Security verification failed',
        summaryBody: 'This callback did not match the active CLI login request. Nothing was saved.',
        noteTitle: 'Start a fresh login',
        noteBody: 'Close this window, return to your terminal, and run this command to try again:',
        noteCommand: 'tiangong-lca auth login',
      },
      code_missing: {
        title: 'Authorization code missing - TianGong LCA CLI',
        heading: 'Authorization code missing',
        summaryTitle: 'Incomplete callback response',
        summaryBody:
          'The callback did not include a valid authorization code, so sign-in could not continue.',
        noteTitle: 'Start a fresh login',
        noteBody: 'Close this window, return to your terminal, and run this command to try again:',
        noteCommand: 'tiangong-lca auth login',
      },
      not_found: {
        title: 'Not found - TianGong LCA CLI',
        heading: 'Not found',
        summaryTitle: 'Unsupported callback path',
        summaryBody:
          'This temporary local server only accepts the active CLI OAuth callback request.',
        noteTitle: 'Waiting for OAuth login',
        noteBody: 'Return to the authorization tab or check your terminal to continue signing in.',
      },
    },
  },
  'zh-CN': {
    shortLabel: '中文',
    nativeLabel: '简体中文',
    brand: '天工 LCA CLI',
    switcherLabel: '语言',
    pages: {
      complete: {
        title: '授权已完成 - 天工 LCA CLI',
        heading: '授权已完成',
        summaryTitle: '连接已批准',
        summaryBody: '您现在可以关闭此窗口并返回 CLI。',
        noteTitle: '请在终端继续完成登录',
        noteBody: 'CLI 正在验证您的会话。之后可在“账户 → 已连接应用”中撤销此连接。',
      },
      denied: {
        title: '授权未完成 - 天工 LCA CLI',
        heading: '授权未完成',
        summaryTitle: '登录已取消或被拒绝',
        summaryBody: '本次授权请求未获批准，未创建本地 CLI 会话。',
        noteTitle: '需要重试？',
        noteBody: '请关闭此窗口，返回终端并运行以下命令重新发起登录：',
        noteCommand: 'tiangong-lca auth login',
      },
      state_mismatch: {
        title: 'OAuth 状态校验不匹配 - 天工 LCA CLI',
        heading: 'OAuth 状态校验不匹配',
        summaryTitle: '安全校验未通过',
        summaryBody: '此回调与当前活跃的 CLI 登录请求不匹配，未保存任何会话信息。',
        noteTitle: '请重新发起登录',
        noteBody: '请关闭此窗口，返回终端并运行以下命令重试：',
        noteCommand: 'tiangong-lca auth login',
      },
      code_missing: {
        title: '缺少授权码 - 天工 LCA CLI',
        heading: '缺少授权码',
        summaryTitle: '回调响应不完整',
        summaryBody: '回调未包含有效的授权码，登录流程无法继续。',
        noteTitle: '请重新发起登录',
        noteBody: '请关闭此窗口，返回终端并运行以下命令重试：',
        noteCommand: 'tiangong-lca auth login',
      },
      not_found: {
        title: '页面未找到 - 天工 LCA CLI',
        heading: '页面未找到',
        summaryTitle: '不支持的回调路径',
        summaryBody: '此临时本地服务仅接受当前 CLI 的 OAuth 回调请求。',
        noteTitle: '等待 OAuth 登录',
        noteBody: '请返回授权标签页或查看终端以继续完成登录。',
      },
    },
  },
  'de-DE': {
    shortLabel: 'DE',
    nativeLabel: 'Deutsch',
    brand: 'TianGong LCA CLI',
    switcherLabel: 'Sprache',
    pages: {
      complete: {
        title: 'Autorisierung abgeschlossen - TianGong LCA CLI',
        heading: 'Autorisierung abgeschlossen',
        summaryTitle: 'Verbindung genehmigt',
        summaryBody: 'Sie können dieses Fenster jetzt schließen und zur CLI zurückkehren.',
        noteTitle: 'Anmeldung im Terminal abschließen',
        noteBody:
          'Die CLI überprüft Ihre Sitzung. Sie können diese Verbindung später unter Konto → Verbundene Apps widerrufen.',
      },
      denied: {
        title: 'Autorisierung nicht abgeschlossen - TianGong LCA CLI',
        heading: 'Autorisierung nicht abgeschlossen',
        summaryTitle: 'Anmeldung abgebrochen oder abgelehnt',
        summaryBody:
          'Die Autorisierungsanfrage wurde nicht genehmigt; es wurde keine lokale CLI-Sitzung erstellt.',
        noteTitle: 'Erneut versuchen?',
        noteBody:
          'Schließen Sie dieses Fenster, kehren Sie zum Terminal zurück und führen Sie folgenden Befehl aus:',
        noteCommand: 'tiangong-lca auth login',
      },
      state_mismatch: {
        title: 'OAuth-Status stimmt nicht überein - TianGong LCA CLI',
        heading: 'OAuth-Status stimmt nicht überein',
        summaryTitle: 'Sicherheitsprüfung fehlgeschlagen',
        summaryBody:
          'Dieser Rückruf passt nicht zur aktiven CLI-Anmeldeanfrage. Es wurde nichts gespeichert.',
        noteTitle: 'Neue Anmeldung starten',
        noteBody:
          'Schließen Sie dieses Fenster, kehren Sie zum Terminal zurück und führen Sie folgenden Befehl aus:',
        noteCommand: 'tiangong-lca auth login',
      },
      code_missing: {
        title: 'Autorisierungscode fehlt - TianGong LCA CLI',
        heading: 'Autorisierungscode fehlt',
        summaryTitle: 'Unvollständiger Rückruf',
        summaryBody:
          'Der Rückruf enthielt keinen gültigen Autorisierungscode; die Anmeldung konnte nicht fortgesetzt werden.',
        noteTitle: 'Neue Anmeldung starten',
        noteBody:
          'Schließen Sie dieses Fenster, kehren Sie zum Terminal zurück und führen Sie folgenden Befehl aus:',
        noteCommand: 'tiangong-lca auth login',
      },
      not_found: {
        title: 'Nicht gefunden - TianGong LCA CLI',
        heading: 'Nicht gefunden',
        summaryTitle: 'Nicht unterstützter Rückrufpfad',
        summaryBody:
          'Dieser temporäre lokale Server akzeptiert nur die aktive CLI-OAuth-Rückrufanfrage.',
        noteTitle: 'Warten auf OAuth-Anmeldung',
        noteBody:
          'Kehren Sie zum Autorisierungs-Tab zurück oder prüfen Sie Ihr Terminal, um fortzufahren.',
      },
    },
  },
  'fr-FR': {
    shortLabel: 'FR',
    nativeLabel: 'Français',
    brand: 'TianGong LCA CLI',
    switcherLabel: 'Langue',
    pages: {
      complete: {
        title: 'Autorisation terminée - TianGong LCA CLI',
        heading: 'Autorisation terminée',
        summaryTitle: 'Connexion approuvée',
        summaryBody: 'Vous pouvez fermer cette fenêtre et revenir à la CLI.',
        noteTitle: 'Terminez la connexion dans votre terminal',
        noteBody:
          'La CLI vérifie votre session. Vous pourrez révoquer cette connexion dans Compte → Applications connectées.',
      },
      denied: {
        title: 'Autorisation non terminée - TianGong LCA CLI',
        heading: 'Autorisation non terminée',
        summaryTitle: 'Connexion annulée ou refusée',
        summaryBody:
          'La demande d’autorisation n’a pas été approuvée ; aucune session CLI locale n’a été créée.',
        noteTitle: 'Réessayer ?',
        noteBody:
          'Fermez cette fenêtre, revenez à votre terminal et exécutez la commande ci-dessous :',
        noteCommand: 'tiangong-lca auth login',
      },
      state_mismatch: {
        title: 'Incohérence d’état OAuth - TianGong LCA CLI',
        heading: 'Incohérence d’état OAuth',
        summaryTitle: 'Échec de la vérification de sécurité',
        summaryBody:
          'Ce rappel ne correspond pas à la demande de connexion CLI en cours. Rien n’a été enregistré.',
        noteTitle: 'Relancer la connexion',
        noteBody:
          'Fermez cette fenêtre, revenez à votre terminal et exécutez la commande ci-dessous :',
        noteCommand: 'tiangong-lca auth login',
      },
      code_missing: {
        title: 'Code d’autorisation manquant - TianGong LCA CLI',
        heading: 'Code d’autorisation manquant',
        summaryTitle: 'Réponse de rappel incomplète',
        summaryBody:
          'Le rappel ne contenait pas de code d’autorisation valide ; la connexion n’a pas pu continuer.',
        noteTitle: 'Relancer la connexion',
        noteBody:
          'Fermez cette fenêtre, revenez à votre terminal et exécutez la commande ci-dessous :',
        noteCommand: 'tiangong-lca auth login',
      },
      not_found: {
        title: 'Introuvable - TianGong LCA CLI',
        heading: 'Introuvable',
        summaryTitle: 'Chemin de rappel non pris en charge',
        summaryBody:
          'Ce serveur local temporaire n’accepte que la requête de rappel OAuth CLI active.',
        noteTitle: 'En attente de connexion OAuth',
        noteBody: 'Revenez à l’onglet d’autorisation ou consultez votre terminal pour continuer.',
      },
    },
  },
};

const SHIELD_ICON_SVG =
  '<svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3 4.5 6.2v5.4c0 4.8 3.2 9.1 7.5 10.4 4.3-1.3 7.5-5.6 7.5-10.4V6.2L12 3Z"/><path d="m9 12.2 2 2 4.2-4.4"/></svg>';

const CHECK_ICON_SVG =
  '<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>';

const ERROR_ICON_SVG =
  '<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8v4.5"/><path d="M12 16h.01"/></svg>';

const TERMINAL_ICON_SVG =
  '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="m6 8 4 4-4 4"/><path d="M12 16h6"/></svg>';

const CALLBACK_PAGE_CSS = [
  ':root{color-scheme:light;--consent-primary:#5c246a;--consent-surface:#ffffff;--consent-canvas:#f5f5f5;--consent-text:rgba(0,0,0,.88);--consent-muted:rgba(0,0,0,.65);--consent-border:#f0f0f0;--consent-primary-soft:#f4eff6;--consent-primary-soft:color-mix(in srgb,var(--consent-surface) 92%,var(--consent-primary));--consent-panel-bg:#faf8fb;--consent-panel-bg:color-mix(in srgb,var(--consent-surface) 97%,var(--consent-primary));--consent-icon-bg:#eee6f1;--consent-icon-bg:color-mix(in srgb,var(--consent-surface) 88%,var(--consent-primary));--consent-danger:#cf1322;--consent-danger-bg:#fff2f0;--consent-danger-border:#ffccc7;}',
  '*,*::before,*::after{box-sizing:border-box;}',
  'body{margin:0;background:var(--consent-canvas);color:var(--consent-text);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Helvetica Neue",Arial,"PingFang SC","Hiragino Sans GB","Microsoft YaHei",sans-serif;-webkit-font-smoothing:antialiased;}',
  '.page{display:grid;min-height:100vh;min-height:100dvh;padding:24px;place-items:center;}',
  '.locale-input{position:absolute;width:1px;height:1px;margin:-1px;padding:0;overflow:hidden;clip-path:inset(50%);border:0;white-space:nowrap;}',
  '.card{width:min(100%,620px);padding:32px 40px;background:var(--consent-surface);border:1px solid var(--consent-border);border-radius:8px;box-shadow:0 8px 32px rgb(42 23 48 / 5%);}',
  '.card-top{display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;}',
  '.brand-row{display:flex;align-items:center;gap:10px;min-width:0;}',
  '.brand-mark{display:inline-flex;align-items:center;justify-content:center;color:var(--consent-primary);line-height:1;flex:0 0 auto;}',
  '.eyebrow{color:var(--consent-primary);font-size:15px;font-weight:600;line-height:1.5;}',
  '.locale-switcher{display:inline-flex;align-items:center;gap:2px;padding:3px;border:1px solid var(--consent-border);border-radius:8px;background:#fafafa;}',
  '.locale-pill{display:inline-flex;align-items:center;justify-content:center;min-height:28px;padding:0 10px;border-radius:6px;color:var(--consent-muted);font-size:13px;font-weight:500;line-height:1;cursor:pointer;user-select:none;}',
  '.locale-pill:hover{color:var(--consent-primary);}',
  '.locale-panel,.locale-inline{display:none;}',
  '#locale-zh-CN:checked~.card .locale-panel[data-locale="zh-CN"],#locale-en-US:checked~.card .locale-panel[data-locale="en-US"],#locale-de-DE:checked~.card .locale-panel[data-locale="de-DE"],#locale-fr-FR:checked~.card .locale-panel[data-locale="fr-FR"]{display:block;}',
  '#locale-zh-CN:checked~.card .locale-inline[data-locale="zh-CN"],#locale-en-US:checked~.card .locale-inline[data-locale="en-US"],#locale-de-DE:checked~.card .locale-inline[data-locale="de-DE"],#locale-fr-FR:checked~.card .locale-inline[data-locale="fr-FR"]{display:inline;}',
  '#locale-zh-CN:checked~.card label[for="locale-zh-CN"],#locale-en-US:checked~.card label[for="locale-en-US"],#locale-de-DE:checked~.card label[for="locale-de-DE"],#locale-fr-FR:checked~.card label[for="locale-fr-FR"]{background:var(--consent-primary-soft);color:var(--consent-primary);font-weight:600;}',
  '#locale-zh-CN:focus-visible~.card label[for="locale-zh-CN"],#locale-en-US:focus-visible~.card label[for="locale-en-US"],#locale-de-DE:focus-visible~.card label[for="locale-de-DE"],#locale-fr-FR:focus-visible~.card label[for="locale-fr-FR"]{outline:2px solid var(--consent-primary);outline-offset:2px;}',
  '.heading{margin:20px 0 0;font-size:28px;font-weight:600;line-height:1.35;color:var(--consent-text);overflow-wrap:anywhere;}',
  '.status-box{display:flex;align-items:flex-start;gap:16px;margin-top:24px;padding:18px 20px;border-radius:12px;}',
  '.status-success{border:1px solid var(--consent-border);background:var(--consent-surface);}',
  '.status-error{border:1px solid var(--consent-danger-border);background:var(--consent-danger-bg);}',
  '.status-icon{display:grid;place-items:center;width:36px;height:36px;margin-top:2px;border-radius:50%;flex:0 0 auto;}',
  '.status-success .status-icon{background:var(--consent-primary-soft);color:var(--consent-primary);}',
  '.status-error .status-icon{background:rgba(207,19,34,.1);color:var(--consent-danger);}',
  '.status-copy,.note-copy{min-width:0;flex:1;}',
  '.status-title{margin:0;font-size:16px;font-weight:600;line-height:1.5;color:var(--consent-text);}',
  '.status-error .status-title{color:var(--consent-danger);}',
  '.status-body{margin:4px 0 0;font-size:15px;line-height:1.6;color:var(--consent-text);overflow-wrap:anywhere;}',
  '.note-box{display:grid;grid-template-columns:36px minmax(0,1fr);align-items:start;gap:14px;margin-top:16px;padding:14px 18px;border-radius:10px;background:var(--consent-panel-bg);}',
  '.note-icon{display:grid;place-items:center;width:36px;height:36px;margin-top:2px;border-radius:50%;background:var(--consent-icon-bg);color:var(--consent-primary);}',
  '.note-title{margin:0;font-size:14px;font-weight:600;line-height:1.6;color:var(--consent-text);}',
  '.note-body{margin:4px 0 0;font-size:14px;line-height:1.6;color:var(--consent-muted);overflow-wrap:anywhere;}',
  '.note-command{display:inline-block;margin-top:10px;padding:6px 10px;border:1px solid var(--consent-border);border-radius:6px;background:var(--consent-surface);color:var(--consent-primary);font-family:ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,monospace;font-size:13px;line-height:1.4;overflow-wrap:anywhere;}',
  '@media (max-width:600px){.page{padding:16px 12px;align-items:start;}.card{padding:24px 20px;}.heading{font-size:24px;}.status-box{gap:12px;padding:14px 16px;}.note-box{gap:12px;padding:14px;}}',
].join('');

type SpawnedBrowser = {
  once(event: 'error', listener: (error: Error) => void): SpawnedBrowser;
  once(event: 'spawn', listener: () => void): SpawnedBrowser;
  unref(): void;
};

export type BrowserSpawn = (
  command: string,
  args: string[],
  options: { detached: true; shell: false; stdio: 'ignore' },
) => SpawnedBrowser;

export type OAuthLoopbackBinding = {
  redirectUri: string;
  hostname: '127.0.0.1';
  port: number;
  pathname: typeof CALLBACK_PATH;
};

export const SYSTEM_BROWSER_OPTIONS = {
  platform: process.platform,
  spawnImpl: spawn as unknown as BrowserSpawn,
} satisfies { platform: NodeJS.Platform; spawnImpl: BrowserSpawn };

function trimString(value: unknown): string {
  return typeof value === 'string' ? value.trim() : '';
}

export function requireOAuthLoopbackRedirectUri(value: string): OAuthLoopbackBinding {
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    throw new CliError('OAuth redirect URI is invalid.', {
      code: 'OAUTH_REDIRECT_URI_INVALID',
      exitCode: 2,
    });
  }

  const port = Number(parsed.port);
  if (
    parsed.protocol !== 'http:' ||
    parsed.hostname !== '127.0.0.1' ||
    parsed.username ||
    parsed.password ||
    parsed.pathname !== CALLBACK_PATH ||
    parsed.search ||
    parsed.hash ||
    !Number.isSafeInteger(port) ||
    port < 1024 ||
    port > 65535
  ) {
    throw new CliError(
      'OAuth redirect URI must be an exact http://127.0.0.1:<port>/oauth/callback URL.',
      {
        code: 'OAUTH_REDIRECT_URI_INVALID',
        exitCode: 2,
      },
    );
  }

  return {
    redirectUri: parsed.toString(),
    hostname: '127.0.0.1',
    port,
    pathname: CALLBACK_PATH,
  };
}

function browserCommand(platform: NodeJS.Platform, authorizationUrl: string) {
  switch (platform) {
    case 'darwin':
      return { command: 'open', args: [authorizationUrl] };
    case 'win32':
      return {
        command: 'rundll32.exe',
        args: ['url.dll,FileProtocolHandler', authorizationUrl],
      };
    case 'linux':
      return { command: 'xdg-open', args: [authorizationUrl] };
    default:
      throw new CliError(`Cannot open a browser automatically on ${platform}.`, {
        code: 'OAUTH_BROWSER_UNSUPPORTED',
        exitCode: 1,
      });
  }
}

export async function openSystemBrowser(
  authorizationUrl: string,
  options: {
    platform: NodeJS.Platform;
    spawnImpl: BrowserSpawn;
  },
): Promise<void> {
  const target = browserCommand(options.platform, authorizationUrl);
  const spawnImpl = options.spawnImpl;

  await new Promise<void>((resolve, reject) => {
    let child: SpawnedBrowser;
    try {
      child = spawnImpl(target.command, target.args, {
        detached: true,
        shell: false,
        stdio: 'ignore',
      });
    } catch (error) {
      reject(
        new CliError('Failed to start the system browser.', {
          code: 'OAUTH_BROWSER_OPEN_FAILED',
          exitCode: 1,
          details: error instanceof Error ? error.message : String(error),
        }),
      );
      return;
    }

    let settled = false;
    child.once('error', (error) => {
      if (settled) return;
      settled = true;
      reject(
        new CliError('Failed to start the system browser.', {
          code: 'OAUTH_BROWSER_OPEN_FAILED',
          exitCode: 1,
          details: error.message,
        }),
      );
    });
    child.once('spawn', () => {
      if (settled) return;
      settled = true;
      child.unref();
      resolve();
    });
  });
}

function safeStateEqual(actual: string, expected: string): boolean {
  const actualBytes = Buffer.from(actual, 'utf8');
  const expectedBytes = Buffer.from(expected, 'utf8');
  return (
    actualBytes.byteLength === expectedBytes.byteLength &&
    timingSafeEqual(actualBytes, expectedBytes)
  );
}

function resolveOAuthCallbackLocale(acceptLanguage: string | undefined): OAuthCallbackLocale {
  if (!acceptLanguage) return DEFAULT_CALLBACK_LOCALE;
  let bestLocale: OAuthCallbackLocale = DEFAULT_CALLBACK_LOCALE;
  let bestWeight = 0;
  for (const rawEntry of acceptLanguage.slice(0, ACCEPT_LANGUAGE_MAX_LENGTH).split(',')) {
    const [rawTag, ...params] = rawEntry.split(';');
    const primary = rawTag.trim().toLowerCase().split('-')[0];
    const locale = PRIMARY_LANGUAGE_LOCALE.get(primary);
    if (!locale) continue;
    let weight = 1;
    for (const param of params) {
      const trimmedParam = param.trim();
      if (!/^q\s*=/iu.test(trimmedParam)) continue;
      const match = /^q\s*=\s*(1(?:\.0{0,3})?|0(?:\.[0-9]{0,3})?)$/iu.exec(trimmedParam);
      weight = match ? Number(match[1]) : 0;
      break;
    }
    if (weight > bestWeight) {
      bestWeight = weight;
      bestLocale = locale;
    }
  }
  return bestLocale;
}

function renderOAuthCallbackPage(kind: OAuthCallbackPageKind, locale: OAuthCallbackLocale): string {
  const isSuccess = kind === 'complete';
  const statusClass = isSuccess ? 'status-success' : 'status-error';
  const statusRole = isSuccess ? 'status' : 'alert';
  const statusIcon = isSuccess ? CHECK_ICON_SVG : ERROR_ICON_SVG;
  const activeCatalog = CALLBACK_COPY[locale];

  const radioInputs = OAUTH_CALLBACK_LOCALES.map(
    (entryLocale) =>
      `<input class="locale-input" type="radio" name="locale" id="locale-${entryLocale}"${entryLocale === locale ? ' checked' : ''}>`,
  ).join('');

  const brandLabels = OAUTH_CALLBACK_LOCALES.map(
    (entryLocale) =>
      `<span class="locale-inline" data-locale="${entryLocale}" lang="${entryLocale}">${CALLBACK_COPY[entryLocale].brand}</span>`,
  ).join('');

  const switcherPills = OAUTH_CALLBACK_LOCALES.map(
    (entryLocale) =>
      `<label class="locale-pill" for="locale-${entryLocale}" lang="${entryLocale}" title="${CALLBACK_COPY[entryLocale].nativeLabel}">${CALLBACK_COPY[entryLocale].shortLabel}</label>`,
  ).join('');

  const localePanels = OAUTH_CALLBACK_LOCALES.map((entryLocale) => {
    const copy = CALLBACK_COPY[entryLocale].pages[kind];
    const commandBlock = copy.noteCommand
      ? `<code class="note-command">${copy.noteCommand}</code>`
      : '';
    return `<section class="locale-panel" data-locale="${entryLocale}" lang="${entryLocale}"><h1 class="heading">${copy.heading}</h1><div class="status-box ${statusClass}" role="${statusRole}"><span class="status-icon" aria-hidden="true">${statusIcon}</span><div class="status-copy"><p class="status-title">${copy.summaryTitle}</p><p class="status-body">${copy.summaryBody}</p></div></div><aside class="note-box"><span class="note-icon" aria-hidden="true">${TERMINAL_ICON_SVG}</span><div class="note-copy"><p class="note-title">${copy.noteTitle}</p><p class="note-body">${copy.noteBody}</p>${commandBlock}</div></aside></section>`;
  }).join('');

  return `<!doctype html><html lang="${locale}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${activeCatalog.pages[kind].title}</title><style>${CALLBACK_PAGE_CSS}</style></head><body><main class="page">${radioInputs}<article class="card"><header class="card-top"><div class="brand-row"><span class="brand-mark" aria-hidden="true">${SHIELD_ICON_SVG}</span><span class="eyebrow">${brandLabels}</span></div><div class="locale-switcher" role="group" aria-label="${activeCatalog.switcherLabel}">${switcherPills}</div></header>${localePanels}</article></main></body></html>`;
}

function writeResponse(
  response: ServerResponse,
  status: number,
  locale: OAuthCallbackLocale,
  kind: OAuthCallbackPageKind,
): void {
  response.writeHead(status, {
    'Cache-Control': 'no-store',
    Connection: 'close',
    'Content-Language': locale,
    'Content-Type': 'text/html; charset=utf-8',
    'Content-Security-Policy':
      "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'",
    'Referrer-Policy': 'no-referrer',
    Vary: 'Accept-Language',
    'X-Content-Type-Options': 'nosniff',
  });
  response.end(renderOAuthCallbackPage(kind, locale));
}

function callbackError(message: string, code: string, details?: unknown): CliError {
  return new CliError(message, { code, exitCode: 1, details });
}

export async function receiveOAuthLoopbackCallback(options: {
  redirectUri: string;
  expectedState: string;
  timeoutMs: number;
  onListening: () => void | Promise<void>;
}): Promise<string> {
  const binding = requireOAuthLoopbackRedirectUri(options.redirectUri);
  if (!STATE_PATTERN.test(options.expectedState)) {
    throw callbackError('OAuth state is invalid.', 'OAUTH_STATE_INVALID');
  }
  if (
    !Number.isSafeInteger(options.timeoutMs) ||
    options.timeoutMs <= 0 ||
    options.timeoutMs > OAUTH_LOGIN_TIMEOUT_MAX_MS
  ) {
    throw new CliError(
      `OAuth login timeout must be an integer between 1 and ${OAUTH_LOGIN_TIMEOUT_MAX_MS}.`,
      { code: 'OAUTH_LOGIN_TIMEOUT_INVALID', exitCode: 2 },
    );
  }

  return await new Promise<string>((resolve, reject) => {
    let settled = false;
    let timer: NodeJS.Timeout | undefined;
    const server = createServer((request, response) => {
      const callbackUrl = new URL(request.url as string, binding.redirectUri);
      const locale = resolveOAuthCallbackLocale(request.headers['accept-language']);

      if (request.method !== 'GET' || callbackUrl.pathname !== binding.pathname) {
        writeResponse(response, 404, locale, 'not_found');
        return;
      }

      const stateValues = callbackUrl.searchParams.getAll('state');
      const codeValues = callbackUrl.searchParams.getAll('code');
      const errorValue = trimString(callbackUrl.searchParams.get('error'));
      if (
        stateValues.length !== 1 ||
        !STATE_PATTERN.test(stateValues[0] as string) ||
        !safeStateEqual(stateValues[0] as string, options.expectedState)
      ) {
        finish(callbackError('OAuth callback state did not match.', 'OAUTH_STATE_MISMATCH'), {
          response,
          status: 400,
          locale,
          kind: 'state_mismatch',
        });
        return;
      }

      if (errorValue) {
        const safeError = OAUTH_ERROR_PATTERN.test(errorValue)
          ? errorValue
          : 'authorization_failed';
        finish(
          callbackError('OAuth authorization was not completed.', 'OAUTH_AUTHORIZATION_DENIED', {
            error: safeError,
          }),
          { response, status: 400, locale, kind: 'denied' },
        );
        return;
      }

      const authorizationCode = codeValues.length === 1 ? trimString(codeValues[0]) : '';
      if (!authorizationCode || authorizationCode.length > 4096) {
        finish(
          callbackError(
            'OAuth callback did not contain one authorization code.',
            'OAUTH_AUTHORIZATION_CODE_INVALID',
          ),
          { response, status: 400, locale, kind: 'code_missing' },
        );
        return;
      }

      finish(null, { response, status: 200, locale, kind: 'complete' }, authorizationCode);
    });

    const finish = (
      error: CliError | null,
      reply?: {
        response: ServerResponse;
        status: number;
        locale: OAuthCallbackLocale;
        kind: OAuthCallbackPageKind;
      },
      authorizationCode?: string,
    ) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      if (server.listening) server.close();
      const complete = () => {
        reply?.response.off('finish', complete);
        reply?.response.off('close', complete);
        // A speculative browser connection can outlive the callback response.
        server.closeAllConnections();
        if (error) reject(error);
        else resolve(authorizationCode as string);
      };
      if (reply) {
        reply.response.once('finish', complete);
        reply.response.once('close', complete);
        writeResponse(reply.response, reply.status, reply.locale, reply.kind);
        return;
      }
      complete();
    };

    server.once('error', (error) => {
      finish(
        new CliError('Could not bind the OAuth loopback callback.', {
          code: 'OAUTH_LOOPBACK_BIND_FAILED',
          exitCode: 1,
          details: error.message,
        }),
      );
    });

    server.listen(binding.port, binding.hostname, async () => {
      timer = setTimeout(() => {
        finish(callbackError('OAuth login timed out.', 'OAUTH_LOGIN_TIMEOUT'));
      }, options.timeoutMs);
      try {
        await options.onListening();
      } catch (error) {
        finish(
          error instanceof CliError
            ? error
            : new CliError('Could not start OAuth authorization.', {
                code: 'OAUTH_AUTHORIZATION_START_FAILED',
                exitCode: 1,
                details: error instanceof Error ? error.message : String(error),
              }),
        );
      }
    });
  });
}

export const __testInternals = {
  browserCommand,
  callbackError,
  renderOAuthCallbackPage,
  resolveOAuthCallbackLocale,
  safeStateEqual,
  trimString,
  writeResponse,
};
