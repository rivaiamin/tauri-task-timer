// Mirror JIRA workflow status onto task_days — port of apps/tui/src/db/tasks.rs
// `apply_jira_status_to_day` + pipeline row apply.
import { and, eq } from 'drizzle-orm';
import { db, schema, sqlite } from './db';
import { resolveStatusId, jiraStatusImpliesDone } from '$lib/status';
import { upsertIntegration } from './taskService';

const { tasks, taskDays } = schema;

export function findTaskIdByIssueKey(userId: string, issueKey: string): number | null {
	const row = sqlite
		.prepare(
			`SELECT t.id FROM tasks t
       INNER JOIN task_integrations k ON k.task_id = t.id
       WHERE t.user_id = ? AND k."group" = 'jira' AND k.field = 'issue_key'
       AND upper(trim(k.value)) = upper(trim(?))`
		)
		.get(userId, issueKey) as { id: number } | undefined;
	return row?.id ?? null;
}

export function applyJiraStatusToDay(
	userId: string,
	taskId: number,
	jiraStatus: string,
	workDate: string
): boolean {
	const status = jiraStatus.trim();
	if (!status) return false;
	const statusId = resolveStatusId(status);
	if (!statusId) throw new Error(`unknown JIRA status ${JSON.stringify(status)}`);
	upsertIntegration(userId, taskId, 'jira', 'status', status);
	const impliesDone = jiraStatusImpliesDone(status);
	const row = db
		.select({ id: taskDays.id, isRunning: taskDays.isRunning })
		.from(taskDays)
		.innerJoin(tasks, eq(tasks.id, taskDays.taskId))
		.where(
			and(eq(tasks.id, taskId), eq(tasks.userId, userId), eq(taskDays.workDate, workDate))
		)
		.get();
	if (!row || row.isRunning) return false;
	db.update(taskDays)
		.set({
			status: statusId,
			done: impliesDone,
			updatedAt: new Date()
		})
		.where(eq(taskDays.id, row.id))
		.run();
	return true;
}

export function applyJiraStatusForIssueKey(
	userId: string,
	issueKey: string,
	jiraStatus: string,
	workDate: string
): boolean {
	const taskId = findTaskIdByIssueKey(userId, issueKey);
	if (taskId == null) return false;
	return applyJiraStatusToDay(userId, taskId, jiraStatus, workDate);
}

export type PipelineJiraRow = {
	key: string;
	action?: string;
	target_status?: string | null;
};

export function applyPipelineJiraRows(
	userId: string,
	workDate: string,
	rows: PipelineJiraRow[]
): number {
	let applied = 0;
	for (const row of rows) {
		const status = row.target_status?.trim();
		if (!status) continue;
		if (row.action !== 'transition' && row.action !== 'ready_and_transition') continue;
		if (applyJiraStatusForIssueKey(userId, row.key, status, workDate)) applied += 1;
	}
	return applied;
}
