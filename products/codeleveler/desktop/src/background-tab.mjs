// Pure background-task projection for the right workspace tab. Filtering only
// partitions rows the Runtime reported; it never invents a status or a task.

export const BACKGROUND_FILTERS = [
  { id: 'all', label: '全部' },
  { id: 'running', label: '进行中' },
  { id: 'settled', label: '已结束' },
  { id: 'failed', label: '失败' },
];

const FAILED_STATUSES = new Set(['failed', 'lost', 'conflict', 'unknown']);

function isFailed(job) {
  if (job.stopped === true) return false;
  return FAILED_STATUSES.has(job.status) || job.status === 'failed';
}

function jobFailed(job) {
  return FAILED_STATUSES.has(job.status);
}

export function selectBackgroundTasks({ active = [], settled = [], filter = 'all', cleared = null } = {}) {
  const visibleSettled = (settled ?? []).filter(job => job?.task_id === undefined || !cleared?.has(job.task_id));
  if (filter === 'running') {
    return { active: (active ?? []).filter(job => !jobFailed(job)), settled: [] };
  }
  if (filter === 'settled') {
    return { active: [], settled: visibleSettled };
  }
  if (filter === 'failed') {
    return {
      active: (active ?? []).filter(job => jobFailed(job)),
      settled: visibleSettled.filter(job => isFailed(job)),
    };
  }
  return { active: [...(active ?? [])], settled: visibleSettled };
}
