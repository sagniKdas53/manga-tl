import React, { Suspense } from "react";
import { useNavigate } from "react-router-dom";
import AppBar from "@mui/material/AppBar";
import Box from "@mui/material/Box";
import IconButton from "@mui/material/IconButton";
import Stack from "@mui/material/Stack";
import Toolbar from "@mui/material/Toolbar";
import Typography from "@mui/material/Typography";
import DarkModeIcon from "@mui/icons-material/DarkMode";
import LightModeIcon from "@mui/icons-material/LightMode";
import SettingsIcon from "@mui/icons-material/Settings";
import LogoutIcon from "@mui/icons-material/Logout";
import PersonIcon from "@mui/icons-material/Person";
import PreviewIcon from "@mui/icons-material/Preview";
import AdminPanelSettingsIcon from "@mui/icons-material/AdminPanelSettings";

import { useColorMode } from "../hooks/useColorMode";
import type { User } from "../types";

// Lazy-load heavy drawer components — only fetched when user clicks the nav icons
const NotificationCenter = React.lazy(() => import("./NotificationCenter"));
const QueueManager = React.lazy(() => import("./QueueManager"));

import logoDark from "../assets/logo-dark.svg";
import logoLight from "../assets/logo-light.svg";

interface NavBarProps {
  user: User | null;
  activeDrawer: "none" | "queue" | "notifications";
  setActiveDrawer: React.Dispatch<
    React.SetStateAction<"none" | "queue" | "notifications">
  >;
  setIsSettingsOpen: React.Dispatch<React.SetStateAction<boolean>>;
  setIsUserModalOpen: React.Dispatch<React.SetStateAction<boolean>>;
  handleLogout: () => void;
}

export const NavBar: React.FC<NavBarProps> = ({
  user,
  activeDrawer,
  setActiveDrawer,
  setIsSettingsOpen,
  setIsUserModalOpen,
  handleLogout,
}) => {
  const navigate = useNavigate();
  const { mode, toggleMode } = useColorMode();

  return (
    <AppBar
      component="nav"
      position="sticky"
      color="inherit"
      sx={{ bgcolor: "background.paper", color: "text.primary" }}
    >
      <Toolbar variant="dense">
        <Box
          sx={{
            display: "flex",
            alignItems: "center",
            gap: 1,
            cursor: user ? "pointer" : "default",
            flexGrow: 1,
          }}
          onClick={() => user && navigate("/")}
        >
          <Box
            component="img"
            src={(mode === "dark" ? logoDark : logoLight) as string}
            alt="tl-hub"
            sx={{ height: 28, width: "auto" }}
          />
          <Typography
            variant="h6"
            sx={{
              fontWeight: 700,
              color: "text.primary",
            }}
          >
            tl-hub
          </Typography>
        </Box>
        <Stack
          direction="row"
          spacing={1}
        >
          <IconButton
            onClick={toggleMode}
            color="inherit"
            aria-label={`Switch to ${mode === "dark" ? "Light" : "Dark"} Mode`}
            title={`Switch to ${mode === "dark" ? "Light" : "Dark"} Mode`}
          >
            {mode === "dark" ? <LightModeIcon /> : <DarkModeIcon />}
          </IconButton>
          {user && (
            <>
              <IconButton
                onClick={() => setIsSettingsOpen(true)}
                color="inherit"
                aria-label="Settings"
                title="Settings"
              >
                <SettingsIcon />
              </IconButton>
              <Suspense fallback={null}>
                <QueueManager
                  token={user?.token || null}
                  forceOpen={activeDrawer === "queue"}
                  onRequestOpen={() => setActiveDrawer("queue")}
                  onClose={() => setActiveDrawer("none")}
                  onOpenPage={(path) => {
                    setActiveDrawer("none");
                    navigate(path);
                  }}
                />
              </Suspense>
              <Suspense fallback={null}>
                <NotificationCenter
                  token={user?.token || null}
                  canRedo={
                    user?.role === "admin" || user?.role === "translator"
                  }
                  forceOpen={activeDrawer === "notifications"}
                  onRequestOpen={() => setActiveDrawer("notifications")}
                  onClose={() => setActiveDrawer("none")}
                  onOpenPage={(path) => {
                    setActiveDrawer("none");
                    navigate(path);
                  }}
                />
              </Suspense>
              <IconButton
                onClick={() => setIsUserModalOpen(true)}
                color="inherit"
                aria-label="Account"
                title="Account"
              >
                {user.role === "admin" ? (
                  <AdminPanelSettingsIcon />
                ) : user.role === "translator" ? (
                  <PersonIcon />
                ) : (
                  <PreviewIcon />
                )}
              </IconButton>
              <IconButton
                onClick={handleLogout}
                size="small"
                color="inherit"
                sx={{ minWidth: "auto" }}
                aria-label="Sign Out"
                title="Sign Out"
              >
                <LogoutIcon />
              </IconButton>
            </>
          )}
        </Stack>
      </Toolbar>
    </AppBar>
  );
};
