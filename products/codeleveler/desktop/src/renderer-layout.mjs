// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: layout.
// Factory with explicit live-binding accessors passed through `deps`.
export function createLayoutModule(deps) {
/* ----------------------------------------------------------------- layout */

// Single source for the docked right-pane width. Mirrors the sheet geometry in
// styles.css: a docked sidebar takes 280px, a collapsed sidebar leaves an 8px
// leading sheet margin, and a docked right pane adds trailing margins to the
// main column and to itself.
const SHEET_GAP = 8;
const SIDEBAR_WIDTH = 280;
const RIGHT_MIN_WIDTH = 320;
// The default adaptive width never squeezes the reading column below 584px
// (1280px window with the 280px sidebar and sheet margins). An explicit
// pointer or keyboard resize may compress the column to 400px, where the
// composer switches to its compact container layout.
const MAIN_MIN_DEFAULT = 584;
const MAIN_MIN_USER = 400;

function layout() {
  const narrow = innerWidth < 1024;
  const sidebarOpen = narrow && document.body.classList.contains('sidebar-open');
  const sidebarCollapsed = narrow ? !sidebarOpen : deps.wideSidebarCollapsed;
  document.body.classList.toggle('sidebar-collapsed', sidebarCollapsed);
  deps.$('sidebar').inert = sidebarCollapsed;
  deps.$('sidebar').setAttribute('aria-hidden', String(sidebarCollapsed));
  const sidebarWidth = sidebarCollapsed ? 0 : SIDEBAR_WIDTH;
  deps.$('leading-seat').hidden = !sidebarCollapsed;
  const available = innerWidth - sidebarWidth - MAIN_MIN_USER;
  const overlay = innerWidth < 768 || available < 300;
  document.body.classList.toggle('rightbar-overlay', overlay && deps.rightbarOpen && !deps.rightbarExpanded);
  // The narrow sidebar is an overlay drawer and consumes no column width once
  // the right pane is docked beside the main column.
  const dockedSidebarWidth = narrow ? 0 : sidebarWidth;
  const frameOverhead = dockedSidebarWidth + (sidebarCollapsed ? SHEET_GAP : 0) + SHEET_GAP * 2;
  const userWidth = Number.isFinite(deps.rightbarWidth) ? Math.max(RIGHT_MIN_WIDTH, deps.rightbarWidth) : null;
  const preferredWidth = userWidth ?? Math.max(RIGHT_MIN_WIDTH, Math.round(innerWidth * 0.45));
  const mainFloor = userWidth === null ? MAIN_MIN_DEFAULT : MAIN_MIN_USER;
  const widthCap = Math.max(RIGHT_MIN_WIDTH, innerWidth - frameOverhead - mainFloor);
  const renderedWidth = overlay ? innerWidth : Math.max(RIGHT_MIN_WIDTH, Math.min(preferredWidth, widthCap));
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
