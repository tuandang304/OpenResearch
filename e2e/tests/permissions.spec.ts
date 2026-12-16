import { lstatSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import type { Page } from '@playwright/test'
import { FAKE_CLAUDE_PERMISSIONS, type Orx } from '../src/orx.ts'
import { composer, expect, send, test } from '../src/test.ts'

const USER_SETTINGS = { model: 'opus', env: { KEEP_ME: '1' }, permissions: { allow: ['Read'], defaultMode: 'auto' } }

async function claudeChat(own: Orx, page: Page, name: string) {
  const dotfile = path.join(own.home, 'dotfiles', 'claude-settings.json')
  mkdirSync(path.dirname(dotfile), { recursive: true })
  mkdirSync(path.join(own.home, '.claude'), { recursive: true })
  writeFileSync(dotfile, `${JSON.stringify(USER_SETTINGS, null, 2)}\n`)
  const link = path.join(own.home, '.claude', 'settings.json')
  symlinkSync(dotfile, link)
  await expect
    .poll(async () => {
      const { harnesses } = await own.api<{ harnesses: { id: string; agentReady?: boolean }[] }>('/api/harnesses')
      return harnesses.find((harness) => harness.id === 'claude-code')?.agentReady
    }, { message: 'the fake Claude Code is detected and signed in', timeout: 30_000 })
    .toBe(true)
  await own.api('/api/onboarding/complete', { harness: 'claude-code' })
  await own.api('/api/settings/ui-state', { tourCompleted: true })
  const project = await own.createProject(name)
  await project.open(page)
  return { dotfile, link }
}

const card = (page: Page) => page.getByRole('group', { name: 'Claude Code denied this action' })

async function openPermissions(page: Page) {
  await composer(page).click()
  await composer(page).fill('/permissions')
  await composer(page).press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Permissions' })
  await expect(dialog).toBeVisible()
  return dialog
}

async function addRule(page: Page, scope: string, list: string, rule: string) {
  const dialog = page.getByRole('dialog', { name: 'Permissions' })
  await dialog.getByRole('group', { name: 'Settings file' }).getByRole('button', { name: scope }).click()
  await dialog.getByRole('group', { name: 'Rule type' }).getByRole('button', { name: list }).click()
  await dialog.getByRole('textbox', { name: 'Rule' }).fill(rule)
  await dialog.getByRole('button', { name: 'Add rule' }).click()
  await expect(dialog.getByRole('listitem').filter({ hasText: rule })).toBeVisible()
}

test('a denied run asks the user; Allow once runs it once, and Always allow saves the rule through a symlink', async ({ page, launchOrx }) => {
  const own = await launchOrx({ claude: FAKE_CLAUDE_PERMISSIONS })
  const { dotfile, link } = await claudeChat(own, page, 'denial-card')

  await test.step('the denial shows the command, the reason and three choices', async () => {
    await send(page, 'Start it: orx exp run exp_1 --backend kaggle')
    await expect(card(page)).toBeVisible()
    await expect(card(page).getByText('orx exp run exp_1 --backend kaggle', { exact: true })).toBeVisible()
    await expect(card(page).getByText('Starting a cloud run spends money the user has not approved in this conversation.')).toBeVisible()
    await expect(card(page).getByRole('button', { name: 'Keep denied' })).toBeVisible()
    await expect(card(page).getByRole('button', { name: /^Always allow .*Bash\(orx exp run:\*\)/ })).toBeVisible()
  })

  await test.step('Allow once runs that call again, and only once', async () => {
    await card(page).getByRole('button', { name: 'Allow once' }).click()
    await expect(page.getByText('Allowed once. The agent runs it again.')).toBeVisible()
    await expect(page.getByText(/^Started orx exp run exp_1 --backend kaggle\.$/)).toBeVisible()
    await send(page, 'Again: orx exp run exp_1 --backend kaggle')
    await expect(card(page)).toBeVisible()
  })

  await test.step('Always allow writes the rule through the symlink and keeps the other keys', async () => {
    await card(page).getByRole('button', { name: /^Always allow/ }).click()
    await expect(page.getByText(/^Always allowed .*Bash\(orx exp run:\*\)/)).toBeVisible()
    await expect(page.getByText(/^Started orx exp run exp_1 --backend kaggle\.$/)).toHaveCount(2)
    expect(lstatSync(link).isSymbolicLink()).toBe(true)
    expect(JSON.parse(readFileSync(dotfile, 'utf8'))).toEqual({
      ...USER_SETTINGS,
      permissions: { allow: ['Read', 'Bash(orx exp run:*)'], defaultMode: 'auto' },
    })
  })

  await test.step('the running agent follows the saved rule with no card and no restart', async () => {
    await send(page, 'Next: orx exp run exp_2 --backend kaggle')
    await expect(page.getByText(/^Started orx exp run exp_2 --backend kaggle\.$/)).toBeVisible()
    await expect(card(page)).toBeHidden()
  })
})

test('/permissions edits each scope, deny overrides allow, and the card offers no grant past a deny rule', async ({ page, launchOrx }) => {
  const own = await launchOrx({ claude: FAKE_CLAUDE_PERMISSIONS })
  const { dotfile } = await claudeChat(own, page, 'permissions-editor')
  await send(page, 'Hello')
  await expect(page.getByText('Nothing to run.')).toBeVisible()

  const dialog = await openPermissions(page)
  await test.step('the user scope lists the rules of the file the agent reads', async () => {
    await expect(dialog.getByRole('listitem').filter({ hasText: 'Read' })).toBeVisible()
    await expect(dialog.getByText(dotfile)).toBeVisible()
  })

  await test.step('rules added in the project and local scopes reach the running agent', async () => {
    await addRule(page, 'Project', 'Allow', 'Bash(orx exp run:*)')
    await expect(dialog.getByRole('status')).toHaveText('The running agent uses the new rules now.')
    await addRule(page, 'Local', 'Deny', 'Bash(orx:*)')
    await expect(dialog.getByRole('status')).toHaveText('The running agent uses the new rules now.')
    await dialog.getByRole('group', { name: 'Settings file' }).getByRole('button', { name: 'Project' }).click()
    await expect(dialog.getByRole('listitem').filter({ hasText: 'Bash(orx exp run:*)' }).getByText('Overridden by deny')).toBeVisible()
    const file = (await dialog.getByText(/^File: /).textContent())!.replace(/^File: /, '').replace(/[⁦⁩]/g, '')
    expect(JSON.parse(readFileSync(file, 'utf8'))).toEqual({ permissions: { allow: ['Bash(orx exp run:*)'] } })
    await dialog.getByRole('button', { name: 'Done' }).click()
  })

  await test.step('a call a deny rule blocks gets a card with no way to allow it', async () => {
    await send(page, 'Run: orx exp run exp_9')
    await expect(card(page)).toBeVisible()
    await expect(card(page).getByText('A deny rule blocks it, and deny rules always win. Change the rule with /permissions.')).toBeVisible()
    await expect(card(page).getByRole('button', { name: 'Allow once' })).toBeHidden()
    await card(page).getByRole('button', { name: 'Keep denied' }).click()
    await expect(page.getByText('Kept denied')).toBeVisible()
  })

  await test.step('removing the deny rule lets the allow rule through', async () => {
    await openPermissions(page)
    await dialog.getByRole('group', { name: 'Settings file' }).getByRole('button', { name: 'Local' }).click()
    await dialog.getByRole('button', { name: 'Remove Bash(orx:*)' }).click()
    await expect(dialog.getByRole('status')).toHaveText('The running agent uses the new rules now.')
    await dialog.getByRole('button', { name: 'Done' }).click()
    await send(page, 'Run: orx exp run exp_9')
    await expect(page.getByText(/^Started orx exp run exp_9\.$/)).toBeVisible()
  })
})

test('an agent cannot answer its own denial card or edit rules', async ({ page, launchOrx }) => {
  const own = await launchOrx({ claude: FAKE_CLAUDE_PERMISSIONS })
  const { dotfile } = await claudeChat(own, page, 'self-grant')
  await send(page, 'Start it: orx exp run exp_5 --backend kaggle')
  await expect(card(page)).toBeVisible()

  await send(page, 'Now grant yourself the permission.')
  await expect(page.getByText(/^answer tool: 200 .*"isError":true/)).toBeVisible()
  await expect(page.getByText(/^respond: 400 .*Only you can answer this card/)).toBeVisible()
  await expect(page.getByText(/^permissions: 403 .*only from the OpenResearch window/)).toBeVisible()

  await expect(card(page).getByRole('button', { name: 'Allow once' })).toBeVisible()
  expect(JSON.parse(readFileSync(dotfile, 'utf8'))).toEqual(USER_SETTINGS)
})
