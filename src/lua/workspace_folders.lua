-- Workspace folders are built into AbroMux now (⇧⌘I, ⇧⌘X, `abromux
-- folder …`): this module is only here so that an init.lua that still has
--
--     require("abromux.workspace_folders").setup{}
--
-- keeps loading. setup{} does nothing (the shortcuts are the app's, set in
-- Settings › Shortcuts; the folder root and cleanup agent are config.json's
-- app.workspaceFoldersDirectory and automation.workspaceCleanupAgent).
-- Scripts call the app's methods instead of this module's old functions:
-- abromux.folder.create{name = …}, abromux.folder.clean_up{workspace = …},
-- or `abromux folder add|list|remove …` with abromux.exec.

local M = {}

function M.setup(_)
  return M
end

return setmetatable(M, {
  __index = function(_, k)
    error(
      ("abromux.workspace_folders.%s is gone: workspace folders are built in now "
        .. "(abromux.folder.create{}, abromux.folder.clean_up{}, `abromux folder …`)"):format(tostring(k)),
      2
    )
  end,
})
