import { Navigate, Route, Routes } from "react-router";
import { NAV, Shell } from "./layout/Shell";
import { can, useMe, useSetupStatus } from "./lib/session";
import { useApplyBranding } from "./lib/brand";
import { useI18n } from "./lib/i18n";
import { Backups } from "./pages/Backups";
import { Cron } from "./pages/Cron";
import { Databases } from "./pages/Databases";
import { Deployments } from "./pages/Deployments";
import { Dns } from "./pages/Dns";
import { Docker } from "./pages/Docker";
import { Files } from "./pages/Files";
import { Logs } from "./pages/Logs";
import { Monitoring } from "./pages/Monitoring";
import { Security } from "./pages/Security";
import { Ssl } from "./pages/Ssl";
import { Dashboard } from "./pages/Dashboard";
import { JobList, JobPage } from "./pages/Jobs";
import { Login } from "./pages/Login";
import { Placeholder } from "./pages/Placeholder";
import { Settings } from "./pages/Settings";
import { SiteNew } from "./pages/SiteNew";
import { SitePage } from "./pages/SitePage";
import { Sites } from "./pages/Sites";
import { Users } from "./pages/Users";
import { Setup } from "./pages/Setup";
import { Skeleton } from "./ui/kit";

function Splash() {
  return (
    <div className="grid min-h-screen place-items-center">
      <Skeleton className="h-8 w-40" />
    </div>
  );
}

function Unreachable() {
  const { t } = useI18n();
  return (
    <div className="grid min-h-screen place-items-center px-6 text-center">
      <div>
        <h1 className="text-lg font-semibold">ExtraPanel</h1>
        <p className="mt-2 text-[13px] text-muted">{t("err.network")}</p>
        <button type="button" className="mt-4 text-[13px] text-accent-ink hover:underline" onClick={() => location.reload()}>
          {t("common.retry")}
        </button>
      </div>
    </div>
  );
}

export function App() {
  useApplyBranding();
  const setup = useSetupStatus();
  const me = useMe();

  if (setup.isLoading) return <Splash />;
  if (setup.isError) return <Unreachable />;

  // Fresh install: the wizard is the only thing that exists.
  if (setup.data?.setup_required) {
    return (
      <Routes>
        <Route path="/setup" element={<Setup />} />
        <Route path="*" element={<Navigate to="/setup" replace />} />
      </Routes>
    );
  }

  if (me.isLoading) return <Splash />;
  if (me.isError) return <Unreachable />;

  if (!me.data) {
    return (
      <Routes>
        <Route path="/login" element={<Login />} />
        <Route path="*" element={<Navigate to="/login" replace />} />
      </Routes>
    );
  }

  return (
    <Routes>
      <Route path="/login" element={<Navigate to="/" replace />} />
      <Route path="/setup" element={<Navigate to="/" replace />} />
      <Route element={<Shell />}>
        <Route index element={<Dashboard />} />
        <Route path="tasks" element={can(me.data, "jobs") ? <JobList /> : <Navigate to="/" replace />} />
        <Route path="tasks/:id" element={can(me.data, "jobs") ? <JobPage /> : <Navigate to="/" replace />} />
        <Route path="sites" element={can(me.data, "sites") ? <Sites /> : <Navigate to="/" replace />} />
        <Route path="sites/new" element={can(me.data, "sites", "write") ? <SiteNew /> : <Navigate to="/sites" replace />} />
        <Route path="sites/:id" element={can(me.data, "sites") ? <SitePage /> : <Navigate to="/" replace />} />
        <Route path="users" element={can(me.data, "users") ? <Users /> : <Navigate to="/" replace />} />
        <Route path="settings" element={<Settings />} />
        {[
          ["databases", <Databases key="d" />],
          ["ssl", <Ssl key="ssl" />],
          ["dns", <Dns key="dns" />],
          ["deployments", <Deployments key="dp" />],
          ["docker", <Docker key="dk" />],
          ["files", <Files key="f" />],
          ["backups", <Backups key="b" />],
          ["cron", <Cron key="c" />],
          ["logs", <Logs key="l" />],
          ["monitoring", <Monitoring key="m" />],
          ["security", <Security key="s" />],
        ].map(([key, el]) => (
          <Route key={key as string} path={key as string} element={can(me.data, key as string) ? el : <Navigate to="/" replace />} />
        ))}
        {NAV.filter((n) => !n.built).map((n) => (
          <Route key={n.key} path={n.path.slice(1)} element={can(me.data, n.key) ? <Placeholder section={n.key} /> : <Navigate to="/" replace />} />
        ))}
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  );
}
