/** JIRA status id → human label. Keep in sync with apps/tui/src/jira.rs JIRA_STATUSES. */
export const JIRA_STATUSES: { id: string; label: string }[] = [
	{ id: '11', label: 'To Do' },
	{ id: '21', label: 'In Progress' },
	{ id: '31', label: 'Done' },
	{ id: '41', label: 'Local OK' },
	{ id: '51', label: 'Cek di Local' },
	{ id: '61', label: 'Cek di Prod' },
	{ id: '71', label: 'KABARI SEKOLAH' },
	{ id: '81', label: 'BLOCKED' }
];

export const STATUS_LABELS: Record<string, string> = Object.fromEntries(
	JIRA_STATUSES.map((s) => [s.id, s.label])
);

export function resolveStatusId(value: string): string | null {
	const trimmed = value.trim();
	if (!trimmed) return null;
	const byId = JIRA_STATUSES.find((s) => s.id === trimmed);
	if (byId) return byId.id;
	const byLabel = JIRA_STATUSES.find((s) => s.label.toLowerCase() === trimmed.toLowerCase());
	return byLabel?.id ?? null;
}

/** Workflow statuses that mean the day's work is checked off / waiting on pipeline. */
export function jiraStatusImpliesDone(jiraStatus: string): boolean {
	const id = resolveStatusId(jiraStatus);
	if (!id) return false;
	return id === '31' || id === '41' || id === '51' || id === '61' || id === '71';
}

/** Tailwind classes for a status chip, by id or legacy snake_case value. */
const STATUS_COLORS: Record<string, string> = {
	'81': 'bg-red-100 dark:bg-red-900/40 text-red-700 dark:text-red-300',
	blocked: 'bg-red-100 dark:bg-red-900/40 text-red-700 dark:text-red-300',
	'21': 'bg-blue-100 dark:bg-blue-900/40 text-blue-700 dark:text-blue-300',
	in_progress: 'bg-blue-100 dark:bg-blue-900/40 text-blue-700 dark:text-blue-300',
	'31': 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300',
	'41': 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300',
	'51': 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300',
	'61': 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300',
	'71': 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300',
	done: 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300',
	completed: 'bg-green-100 dark:bg-green-900/40 text-green-700 dark:text-green-300'
};
const DEFAULT_CHIP_COLOR = 'bg-gray-100 dark:bg-gray-800 text-gray-600 dark:text-gray-400';

export function statusChipClass(status: string): string {
	return STATUS_COLORS[status] ?? DEFAULT_CHIP_COLOR;
}
