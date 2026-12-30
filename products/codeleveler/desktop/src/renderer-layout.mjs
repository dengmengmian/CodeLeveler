// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: layout.
// Factory with explicit live-binding accessors passed through `deps`.
export function createLayoutModule(deps) {
/* ----------------------------------------------------------------- layout */

function layout() {
  const narrow = innerWidth < 1024;
  const sidebarOpen = narrow && document.body.classList.contains('sidebar-open');
  const sidebarCollapsed = narrow ? !sidebarOpen : deps.wideSidebarCollapsed;
  document.body.classList.toggle('sidebar-collapsed', sidebarCollapsed);
  deps.$('sidebar').inert = sidebarCollapsed;
  deps.$('sidebar').setAttribute('aria-hidden', String(sidebarCollapsed));
  const sidebarWidth = sidebarCollapsed ? 0 : 280;
  deps.$('leading-seat').hidden = !sidebarCollapsed;
  const available = innerWidth - sidebarWidth - 400;
  const overlay = innerWidth < 768 || available < 300;
  document.body.classList.toggle('rightbar-overlay', overlay && deps.rightbarOpen && !deps.rightbarExpanded);
  const preferredWidth = Math.max(300, deps.rightbarWidth ?? Math.round(innerWidth * 0.45));
  const renderedWidth = overlay ? innerWidth : Math.max(300, Math.min(preferredWidth, Math.min(available, Math.round(innerWidth * 0.7))));
  deps.renderedRightWidth = deps.rightbarOpen ? renderedWidth : 0;
  deps.root.style.setProperty('--right-width', `${overlay && deps.rightbarOpen ? innerWidth : renderedWidth}px`);
  deps.$('right-resize').hidden = !deps.rightbarOpen || overlay || deps.rightbarExpanded;
  deps.$('rightbar').hidden = !deps.rightbarOpen;
  const nextMode = deps.nextSummaryMode();
  if (nextMode !== deps.summaryMode) deps.renderSummary();
  else deps.updateSummaryButtons();
  const mainWidth = deps.$('main').clientWidth;
  const chatWidth = Math.round(Math.min(920, Math.max(320, Math.min(Math.max(680, mainWidth * 0.64), mainWidth - 32))));
  deps.root.style.setProperty('--chat-width', `${chatWidth}px`);
  deps.positionContextOverview();
  deps.scheduleBrowserSurface();
}

function closeNarrowSidebar() {
  if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
  layout();
}
  return {
    layout,
    closeNarrowSidebar,
  };
}