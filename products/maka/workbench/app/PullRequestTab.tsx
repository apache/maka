/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { formatCount } from './numberFormat';
import { Clipboard, cleanup, computed, effect, Scroll, signal, Text, untracked, View } from 'nsh';
import { Popover, Tab, Tabs, TextView } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { ChangesStudio } from './ChangesStudio';
import { useHost } from './host';
import { Icon } from './Icon';
import { LoadingState } from './Loading';
import { handleTextViewLinkContextMenuSelect, textViewLinkContextMenu } from './LinkContextMenu';
import { tr } from './locale';
import { readingPlace } from './readingPlace';
import { messageDateTime } from './localDayClock';
import { pullRequestActivity } from './pullRequestActivity';
import { settingsValue } from './settingsOperations';
import {
  formatPrKey,
  type GitHubPullDetail,
  type GitHubPullDetailResult,
  type GitHubReplyCommentResult,
  type GitHubRepoRef,
  type GitHubReviewEvent,
  type GitHubSubmitReviewResult,
  type GitHubTokenResult,
  type ReviewPromptPayload,
  type ReviewStore,
} from './reviewState';
import { errorText, renderText } from './text';
import { toast } from './toastStore';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  dropdownMotionConfig,
  resolveActionFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveInteractiveTransition,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSheetStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { WorkspaceFileTarget } from './workspaceFileState';

function reviewStatus(theme: ResolvedTheme, state: string) {
  switch (state.toUpperCase()) {
    case 'APPROVED':
      return { label: tr('Approved'), color: theme.colors.success };
    case 'CHANGES_REQUESTED':
      return { label: tr('Changes requested'), color: theme.colors.danger };
    case 'COMMENTED':
      return { label: tr('Commented'), color: theme.colors.secondary };
    case 'DISMISSED':
      return { label: tr('Review dismissed'), color: theme.colors.muted };
    default:
      return { label: state || tr('Review'), color: theme.colors.secondary };
  }
}

/** What the reader last looked at, kept with the tab while another one shows. */
export type PullRequestShown = { tab: 'summary' | 'changes' };

export function PullRequestTab(props: {
  sessionId: string;
  repo?: GitHubRepoRef;
  number: number;
  shown: PullRequestShown;
  reviewStore: ReviewStore;
  canPrompt(): boolean;
  deliverPrompt(payload: ReviewPromptPayload, mode: 'insert' | 'send'): boolean;
  openFile(target: WorkspaceFileTarget): void;
  onTitleResolved?(title: string): void;
}) {
  const host = useHost();
  const subTab = signal<'summary' | 'changes'>(props.shown.tab);
  effect(() => {
    props.shown.tab = subTab();
  });
  const place = readingPlace(props.shown, 'summary');
  const detailState = signal<
    | { kind: 'loading' }
    | { kind: 'ready'; result: GitHubPullDetailResult }
    | { kind: 'error'; message: string }
  >({ kind: 'loading' });
  const wide = signal(true);
  const focusFilePath = signal<string | null>(null);

  const reviewMenuOpen = signal(false);
  const reviewEvent = signal<GitHubReviewEvent>('comment');
  const reviewBody = signal('');
  const reviewSubmitting = signal(false);
  const reviewFeedback = signal('');

  const tokenMenuOpen = signal(false);
  const tokenDraft = signal('');
  const tokenSaving = signal(false);
  const tokenError = signal('');

  const commentDraft = signal('');
  const commentSubmitting = signal(false);
  const commentError = signal('');
  const copiedLink = signal(false);

  let alive = true;
  let loadSeq = 0;
  cleanup(() => {
    alive = false;
    loadSeq += 1;
  });

  const loadDetail = async (forceLoading = false) => {
    const seq = ++loadSeq;
    if (detailState().kind !== 'loading' && (forceLoading || detailState().kind !== 'ready')) {
      detailState.set({ kind: 'loading' });
    }
    try {
      const result = await host.query('agent', 'githubPullRequestDetail', {
        sessionId: props.sessionId,
        ...(props.repo ? { repo: props.repo } : {}),
        number: props.number,
        includePatch: true,
      });
      if (!alive || seq !== loadSeq) return;
      detailState.set({ kind: 'ready', result });
      if (result.kind === 'ready') {
        const key = formatPrKey(result.detail.repo, result.detail.number);
        props.reviewStore.setPrThreads(props.sessionId, key, result.detail.threads);
        props.onTitleResolved?.(`#${result.detail.number} ${result.detail.title}`);
      }
    } catch (reason) {
      if (!alive || seq !== loadSeq) return;
      detailState.set({
        kind: 'error',
        message: renderText(errorText(reason, 'Could not load pull request details.')),
      });
    }
  };

  effect(() => {
    void props.sessionId;
    void props.number;
    void props.repo?.host;
    void props.repo?.owner;
    void props.repo?.repo;
    untracked(() => {
      void loadDetail();
    });
  });

  const detail = (): GitHubPullDetail | null => {
    const cur = detailState();
    return cur.kind === 'ready' && cur.result.kind === 'ready' ? cur.result.detail : null;
  };

  const authStatus = () => {
    const cur = detailState();
    if (cur.kind !== 'ready') return null;
    return cur.result.kind === 'ready' ? cur.result.detail.auth : cur.result.auth;
  };

  const prKey = () => {
    const d = detail();
    return d ? formatPrKey(d.repo, d.number) : '';
  };

  const pendingDrafts = computed(() => {
    const key = prKey();
    return key ? props.reviewStore.prDrafts(props.sessionId, key) : [];
  });

  const activity = computed(() => pullRequestActivity(detail()));

  const submitReview = async () => {
    const d = detail();
    const key = prKey();
    if (!d || !key || reviewSubmitting()) return;
    reviewSubmitting.set(true);
    reviewFeedback.set('');
    try {
      const drafts = pendingDrafts();
      const { reply } = await host.control('githubSubmitReview', {
        sessionId: props.sessionId,
        repo: d.repo,
        number: d.number,
        expectedHeadSha: d.headSha,
        event: reviewEvent(),
        body: reviewBody(),
        comments: drafts.map((item) => ({
          path: item.path,
          side: item.side,
          line: item.line,
          ...(item.startLine !== undefined ? { startLine: item.startLine } : {}),
          ...(item.startSide !== undefined ? { startSide: item.startSide } : {}),
          body: item.body,
        })),
      });
      const res = settingsValue(reply) as GitHubSubmitReviewResult;
      if (res.kind === 'submitted') {
        props.reviewStore.clearPrDrafts(props.sessionId, key);
        reviewBody.set('');
        reviewMenuOpen.set(false);
        await loadDetail(false);
      } else if (res.kind === 'stale_head') {
        reviewFeedback.set(
          tr(
            'Pull request head moved to {sha}. Refresh the diff before submitting your comments.',
            {
              sha: res.actualHeadSha.slice(0, 7),
            },
          ),
        );
      } else {
        reviewFeedback.set(res.message || tr('Could not submit GitHub review.'));
      }
    } catch (err) {
      reviewFeedback.set(
        err instanceof Error ? err.message : tr('Could not submit GitHub review.'),
      );
    } finally {
      if (alive) reviewSubmitting.set(false);
    }
  };

  const submitGeneralComment = async () => {
    const d = detail();
    const text = commentDraft().trim();
    if (!d || !text || commentSubmitting()) return;
    commentSubmitting.set(true);
    commentError.set('');
    try {
      const { reply } = await host.control('githubCommentPullRequest', {
        sessionId: props.sessionId,
        repo: d.repo,
        number: d.number,
        body: text,
      });
      const res = settingsValue(reply) as GitHubReplyCommentResult;
      if (res.kind === 'replied') {
        commentDraft.set('');
        await loadDetail(false);
      } else {
        commentError.set(res.message || tr('Could not post GitHub comment.'));
      }
    } catch (err) {
      commentError.set(err instanceof Error ? err.message : tr('Could not post GitHub comment.'));
    } finally {
      if (alive) commentSubmitting.set(false);
    }
  };

  const saveToken = async () => {
    const hostName = detail()?.repo.host ?? props.repo?.host ?? 'github.com';
    const secret = tokenDraft().trim();
    if (!secret || tokenSaving()) return;
    tokenSaving.set(true);
    tokenError.set('');
    try {
      const { reply } = await host.settingsMutation(
        'agent',
        'saveGitHubToken',
        { host: hostName },
        secret,
      );
      const res = settingsValue(reply) as GitHubTokenResult;
      if (res.kind === 'invalid_token') {
        tokenError.set(tr('Invalid token format.'));
      } else {
        tokenDraft.set('');
        tokenMenuOpen.set(false);
        await loadDetail(true);
      }
    } catch (err) {
      tokenError.set(err instanceof Error ? err.message : tr('Could not save GitHub token.'));
    } finally {
      if (alive) tokenSaving.set(false);
    }
  };

  const removeToken = async () => {
    const hostName = detail()?.repo.host ?? props.repo?.host ?? 'github.com';
    if (tokenSaving()) return;
    tokenSaving.set(true);
    tokenError.set('');
    try {
      const { reply } = await host.settingsMutation('agent', 'deleteGitHubToken', {
        host: hostName,
      });
      settingsValue(reply);
      tokenMenuOpen.set(false);
      await loadDetail(true);
    } catch (err) {
      tokenError.set(err instanceof Error ? err.message : tr('Could not remove GitHub token.'));
    } finally {
      if (alive) tokenSaving.set(false);
    }
  };

  const copyPrUrl = async () => {
    const url = detail()?.htmlUrl;
    if (!url) return;
    try {
      const outcome = await Clipboard.writeText(url);
      if (outcome === 'failed') {
        toast.show({
          id: 'pr-link.copy',
          tone: 'danger',
          message: tr('Could not copy to the clipboard.'),
        });
        return;
      }
      if (outcome === 'written') copiedLink.set(true);
    } catch (reason) {
      toast.show({
        id: 'pr-link.copy',
        tone: 'danger',
        message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
      });
    }
  };

  const theme = () => useResolvedTheme();
  const panelText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', { includeSelected: true });
  const selectedTabBg = () =>
    resolveOpaqueLayer(theme().surfaces.panel.states.selected, theme().surfaces.panel.background);
  const groupText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'group', { includeSelected: true });
  const sheetText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'sheet', { includeSelected: true });
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const codeText = () => ({
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  const statusBadge = (d: GitHubPullDetail) => {
    if (d.merged) return { label: tr('Merged'), color: theme().colors.accentText };
    if (d.state === 'closed') return { label: tr('Closed'), color: theme().colors.danger };
    if (d.draft) return { label: tr('Draft'), color: theme().colors.muted };
    return { label: tr('Open'), color: theme().colors.success };
  };

  const errorDetailText = () => {
    const s = detailState();
    if (s.kind === 'error') return s.message;
    if (s.kind === 'ready' && s.result.kind !== 'ready') {
      if (s.result.kind === 'not_found')
        return tr('Pull request #{number} was not found.', { number: String(props.number) });
      return s.result.message;
    }
    return '';
  };

  return (
    <View
      onLayout={({ bounds }) => wide.set(bounds.size.width >= 720)}
      style={{ flex: 1, minHeight: 0, backgroundColor: theme().surfaces.panel.background }}
    >
      {/* Top Sub-Header: [Summary | Changes +added -deleted] ... [Submit Review] [Token] [Copy Link] [Open on GitHub] [Refresh] */}
      <View
        style={{
          minHeight: 36,
          paddingHorizontal: 12,
          paddingVertical: 4,
          borderBottomWidth: 1,
          borderBottomColor: theme().colors.lineSoft,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
        }}
      >
        <Tabs
          orientation="horizontal"
          indicatorStyle={{
            top: 0,
            bottom: 0,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            backgroundColor: theme().surfaces.panel.states.selected,
          }}
          style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flex: 1 }}
        >
          <Tab
            accessibilityLabel={tr('Summary')}
            selected={subTab() === 'summary'}
            onPress={() => subTab.set('summary')}
            style={{
              height: 28,
              paddingHorizontal: 8,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              ...resolveInteractiveTransition(theme()),
              backgroundColor: 'transparent',
              justifyContent: 'center',
            }}
            hoverStyle={
              subTab() === 'summary'
                ? { backgroundColor: selectedTabBg() }
                : { backgroundColor: theme().surfaces.panel.states.hover }
            }
            activeStyle={
              subTab() === 'summary'
                ? { backgroundColor: selectedTabBg() }
                : { backgroundColor: theme().surfaces.panel.states.press }
            }
            focusVisibleStyle={resolveFocusRingStyle(theme())}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: subTab() === 'summary' ? panelText().text : panelText().secondary,
                fontWeight: subTab() === 'summary' ? FONT_WEIGHTS.medium : undefined,
              }}
            >
              {tr('Summary')}
            </Text>
          </Tab>

          <Tab
            accessibilityLabel={tr('Changes')}
            selected={subTab() === 'changes'}
            onPress={() => subTab.set('changes')}
            style={{
              height: 28,
              paddingHorizontal: 8,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              ...resolveInteractiveTransition(theme()),
              backgroundColor: 'transparent',
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
            hoverStyle={
              subTab() === 'changes'
                ? { backgroundColor: selectedTabBg() }
                : { backgroundColor: theme().surfaces.panel.states.hover }
            }
            activeStyle={
              subTab() === 'changes'
                ? { backgroundColor: selectedTabBg() }
                : { backgroundColor: theme().surfaces.panel.states.press }
            }
            focusVisibleStyle={resolveFocusRingStyle(theme())}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: subTab() === 'changes' ? panelText().text : panelText().secondary,
                fontWeight: subTab() === 'changes' ? FONT_WEIGHTS.medium : undefined,
              }}
            >
              {tr('Changes')}
            </Text>
            <If when={detail() !== null}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                <Text
                  style={{
                    ...resolveMenuDetailTextStyle(theme()),
                    color: panelText().success,
                    fontWeight: FONT_WEIGHTS.medium,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {`+${formatCount(detail()!.additions)}`}
                </Text>
                <Text
                  style={{
                    ...resolveMenuDetailTextStyle(theme()),
                    color: panelText().danger,
                    fontWeight: FONT_WEIGHTS.medium,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {`−${formatCount(detail()!.deletions)}`}
                </Text>
              </View>
            </If>
          </Tab>
        </Tabs>

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0 }}>
          {/* Submit Review Popover */}
          <If when={detail() !== null}>
            <Popover
              open={reviewMenuOpen()}
              onOpenChange={({ open }) => reviewMenuOpen.set(open)}
              placement="bottom"
              align="end"
              offset={4}
              margin={8}
              {...dropdownMotionConfig(theme(), 'bottom', 'end')}
              popupStyle={{
                ...resolveFloatingSurfaceStyle(theme(), { padding: 12, maxWidth: 320 }),
                width: 320,
                gap: 12,
              }}
              trigger={
                <Button
                  emphasis={pendingDrafts().length > 0 ? 'primary' : 'default'}
                  surface="panel"
                  fill={pendingDrafts().length > 0 ? undefined : theme().surfaces.group.background}
                  accessibilityLabel={
                    pendingDrafts().length > 0
                      ? tr('Submit review ({count})', { count: pendingDrafts().length })
                      : tr('Submit review')
                  }
                  style={{
                    minHeight: 28,
                    height: 28,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                  }}
                  focusStyle={
                    pendingDrafts().length > 0
                      ? resolveActionFocusStyle(theme())
                      : resolveFocusRingStyle(theme())
                  }
                >
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      color:
                        pendingDrafts().length > 0 ? theme().colors.onAction : groupText().text,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {pendingDrafts().length > 0
                      ? tr('Submit review ({count})', { count: pendingDrafts().length })
                      : tr('Submit review')}
                  </Text>
                  <Icon
                    name="down"
                    size={12}
                    color={pendingDrafts().length > 0 ? theme().colors.onAction : groupText().muted}
                  />
                </Button>
              }
            >
              <View style={{ gap: 8 }}>
                <Input
                  multiline
                  value={reviewBody()}
                  onChange={({ value }) => reviewBody.set(value)}
                  placeholder={tr('Leave a review summary…')}
                  accessibilityLabel={tr('Leave a review summary…')}
                  style={{
                    ...resolveReadingTextStyle(theme()),
                    minHeight: 72,
                    maxHeight: 140,
                    padding: 8,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    backgroundColor: theme().colors.background,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    color: theme().colors.text,
                  }}
                />
                <If when={pendingDrafts().length > 0}>
                  <Text
                    style={{
                      ...resolveMenuDetailTextStyle(theme()),
                      color: theme().colors.muted,
                    }}
                  >
                    {tr('pr.pending_inline_comments', { count: pendingDrafts().length })}
                  </Text>
                </If>
                <View style={{ gap: 2 }}>
                  <Each
                    of={
                      [
                        { id: 'comment', label: tr('Comment') },
                        { id: 'approve', label: tr('Approve') },
                        { id: 'request_changes', label: tr('Request changes') },
                      ] as const
                    }
                    key={(ev) => ev.id}
                  >
                    {(ev) => (
                      <Button
                        emphasis="quiet"
                        surface="floating"
                        accessibilityLabel={ev().label}
                        onPress={() => reviewEvent.set(ev().id)}
                        style={resolveMenuRowStyle(theme())}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon
                          name={reviewEvent() === ev().id ? 'statusRecorded' : 'statusPending'}
                          size={14}
                          color={
                            reviewEvent() === ev().id
                              ? floatingText().accent
                              : floatingText().secondary
                          }
                        />
                        <Text
                          style={{
                            ...resolveSecondaryTextStyle(theme()),
                            color: floatingText().text,
                            flex: 1,
                          }}
                        >
                          {ev().label}
                        </Text>
                      </Button>
                    )}
                  </Each>
                </View>
                <If when={Boolean(reviewFeedback())}>
                  <Text
                    style={{
                      ...resolveMenuDetailTextStyle(theme()),
                      color: floatingText().danger,
                    }}
                  >
                    {reviewFeedback()}
                  </Text>
                </If>
                <Button
                  emphasis="primary"
                  surface="floating"
                  accessibilityLabel={tr('Submit review')}
                  disabled={
                    reviewSubmitting() ||
                    (reviewEvent() !== 'approve' &&
                      reviewBody().trim().length === 0 &&
                      pendingDrafts().length === 0)
                  }
                  onPress={() => void submitReview()}
                  style={{
                    minHeight: 32,
                    height: 32,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  focusStyle={resolveActionFocusStyle(theme())}
                  disabledStyle={resolveDisabledStyle(theme())}
                >
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      color: theme().colors.onAction,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {reviewSubmitting() ? tr('Submitting…') : tr('Submit review')}
                  </Text>
                </Button>
              </View>
            </Popover>
          </If>

          {/* Compact Action Capsule: Token, Copy Link, Open on GitHub, Refresh */}
          <View
            style={{
              height: 28,
              paddingHorizontal: 2,
              borderRadius: resolveThemeNominalRadius(theme(), PILL),
              backgroundColor: theme().surfaces.group.background,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 2,
            }}
          >
            <Popover
              open={tokenMenuOpen()}
              onOpenChange={({ open }) => tokenMenuOpen.set(open)}
              placement="bottom"
              align="end"
              offset={4}
              margin={8}
              {...dropdownMotionConfig(theme(), 'bottom', 'end')}
              popupStyle={{
                ...resolveFloatingSurfaceStyle(theme(), { padding: 12, maxWidth: 280 }),
                width: 280,
                gap: 8,
              }}
              trigger={
                <Button
                  emphasis="quiet"
                  surface="group"
                  pressScale="icon"
                  accessibilityLabel={tr('Configure GitHub token')}
                  tooltip={tr('Configure GitHub token')}
                  style={{
                    width: 24,
                    minHeight: 24,
                    height: 24,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  focusStyle={resolveFocusRingStyle(theme())}
                >
                  <Icon
                    name="lock"
                    size={13}
                    color={authStatus()?.authenticated ? groupText().success : groupText().muted}
                  />
                </Button>
              }
            >
              <View style={{ gap: 8 }}>
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    color: theme().colors.text,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {tr('GitHub authentication')}
                </Text>
                <Input
                  value={tokenDraft()}
                  onChange={({ value }) => tokenDraft.set(value)}
                  placeholder={tr('Personal access token')}
                  accessibilityLabel={tr('Personal access token')}
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    height: 32,
                    paddingHorizontal: 8,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    backgroundColor: theme().colors.background,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    color: theme().colors.text,
                  }}
                />
                <If when={Boolean(tokenError())}>
                  <Text
                    style={{
                      ...resolveMenuDetailTextStyle(theme()),
                      color: floatingText().danger,
                    }}
                  >
                    {tokenError()}
                  </Text>
                </If>
                <View style={{ flexDirection: 'row', gap: 8, justifyContent: 'flex-end' }}>
                  <If when={authStatus()?.tokenSource === 'manual'}>
                    <Button
                      emphasis="default"
                      tone="danger"
                      surface="floating"
                      fill={theme().colors.raised}
                      accessibilityLabel={tr('Remove token')}
                      onPress={() => void removeToken()}
                      style={{
                        minHeight: 28,
                        height: 28,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: resolveThemeNominalRadius(theme(), PILL),
                        justifyContent: 'center',
                      }}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: floatingText().danger,
                        }}
                      >
                        {tr('Remove token')}
                      </Text>{' '}
                    </Button>
                  </If>
                  <Button
                    emphasis="primary"
                    surface="floating"
                    accessibilityLabel={tr('Save token')}
                    disabled={!tokenDraft().trim() || tokenSaving()}
                    onPress={() => void saveToken()}
                    style={{
                      minHeight: 28,
                      height: 28,
                      paddingHorizontal: 12,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(theme(), PILL),
                      justifyContent: 'center',
                    }}
                    focusStyle={resolveActionFocusStyle(theme())}
                    disabledStyle={resolveDisabledStyle(theme())}
                  >
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(theme()),
                        color: theme().colors.onAction,
                        fontWeight: FONT_WEIGHTS.medium,
                      }}
                    >
                      {tr('Save token')}
                    </Text>
                  </Button>
                </View>
              </View>
            </Popover>

            <If when={Boolean(detail()?.htmlUrl)}>
              <Button
                emphasis="quiet"
                surface="group"
                pressScale="icon"
                accessibilityLabel={tr('Copy link')}
                tooltip={copiedLink() ? tr('Copied') : tr('Copy link')}
                onPress={() => void copyPrUrl()}
                style={{
                  width: 24,
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Icon
                  name={copiedLink() ? 'check' : 'link'}
                  size={13}
                  color={copiedLink() ? groupText().success : groupText().secondary}
                />
              </Button>

              <Button
                emphasis="quiet"
                surface="group"
                pressScale="icon"
                accessibilityLabel={tr('Open on GitHub')}
                tooltip={tr('Open on GitHub')}
                onPress={() => {
                  const url = detail()?.htmlUrl;
                  if (!url) return;
                  void host.openBrowser(url).catch((reason) => {
                    toast.show({
                      id: 'pr-link.open',
                      tone: 'danger',
                      message: tr('Could not open link: {reason}', {
                        reason: reason instanceof Error ? reason.message : String(reason),
                      }),
                    });
                  });
                }}
                style={{
                  width: 24,
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Icon name="arrow" size={13} color={groupText().secondary} />
              </Button>
            </If>

            <Button
              emphasis="quiet"
              surface="group"
              pressScale="icon"
              accessibilityLabel={tr('Refresh')}
              tooltip={tr('Refresh')}
              onPress={() => void loadDetail(true)}
              style={{
                width: 24,
                minHeight: 24,
                height: 24,
                paddingHorizontal: 0,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="refresh" size={13} color={groupText().secondary} />
            </Button>
          </View>
        </View>
      </View>

      {/* Body */}
      <If
        when={detailState().kind !== 'loading'}
        else={
          <View style={{ flex: 1, justifyContent: 'center', alignItems: 'center' }}>
            <LoadingState label={tr('Loading…')} />
          </View>
        }
      >
        <If
          when={detail() !== null}
          else={
            <View
              style={{
                flex: 1,
                justifyContent: 'center',
                alignItems: 'center',
                padding: 24,
                gap: 12,
              }}
            >
              <Text
                style={{
                  ...resolveReadingTextStyle(theme()),
                  color: theme().colors.secondary,
                  textAlign: 'center',
                }}
              >
                {errorDetailText()}
              </Text>
            </View>
          }
        >
          <If
            when={subTab() === 'summary'}
            else={
              <ChangesStudio
                sessionId={props.sessionId}
                reviewStore={props.reviewStore}
                canPrompt={props.canPrompt}
                deliverPrompt={props.deliverPrompt}
                openFile={props.openFile}
                prDetail={detail()!}
                focusFilePath={focusFilePath()}
                onFocusFileHandled={() => focusFilePath.set(null)}
              />
            }
          >
            <Scroll
              contentOffset={place.start()}
              onScroll={({ offset }) => place.keep(offset)}
              style={{ flex: 1, minHeight: 0 }}
            >
              <View
                style={{
                  width: '100%',
                  maxWidth: 960,
                  alignSelf: 'center',
                  paddingHorizontal: 24,
                  paddingTop: 24,
                  paddingBottom: 96,
                  flexDirection: wide() ? 'row' : 'column',
                  gap: 32,
                }}
              >
                {/* Left Main PR Summary + Markdown Body + Activity + Comment Box */}
                <View style={{ flex: 1, minWidth: 0, gap: 24 }}>
                  <View style={{ gap: 8 }}>
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <View
                        style={{
                          height: 24,
                          paddingHorizontal: 8,
                          borderRadius: resolveThemeNominalRadius(theme(), PILL),
                          backgroundColor: withAlpha(statusBadge(detail()!).color, 0.13),
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 4,
                        }}
                      >
                        <Icon name="pullRequest" size={12} color={statusBadge(detail()!).color} />
                        <Text
                          style={{
                            ...resolveMenuDetailTextStyle(theme()),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: statusBadge(detail()!).color,
                          }}
                        >
                          {statusBadge(detail()!).label}
                        </Text>
                      </View>
                      <Text
                        style={{
                          ...resolveMenuDetailTextStyle(theme()),
                          color: theme().colors.muted,
                        }}
                      >
                        {`${detail()!.repo.repo} #${detail()!.number}`}
                      </Text>
                    </View>

                    <Text
                      style={[
                        {
                          fontSize: FONT_SIZES.heading,
                          lineHeight: 28,
                          fontWeight: FONT_WEIGHTS.semibold,
                          color: theme().colors.text,
                        },
                        { userSelect: 'text' },
                      ]}
                    >
                      {detail()!.title}
                    </Text>

                    <View
                      style={{
                        flexDirection: 'row',
                        flexWrap: 'wrap',
                        alignItems: 'center',
                        gap: 8,
                      }}
                    >
                      <Icon name="user" size={13} color={theme().colors.secondary} />
                      <Text
                        style={{
                          ...resolveMenuDetailTextStyle(theme()),
                          color: theme().colors.secondary,
                        }}
                      >
                        {detail()!.author}
                      </Text>
                      <Text
                        style={{
                          ...resolveMenuDetailTextStyle(theme()),
                          color: theme().colors.muted,
                        }}
                      >
                        ·
                      </Text>
                      <Text
                        style={{
                          ...codeText(),
                          fontSize: FONT_SIZES.small,
                          color: theme().colors.muted,
                        }}
                      >
                        {`${detail()!.headRef} → ${detail()!.baseRef}`}
                      </Text>
                    </View>
                  </View>

                  {/* PR Markdown Description */}
                  <If when={Boolean(detail()!.body.trim())}>
                    <View style={{ gap: 8 }}>
                      <TextView
                        selectable
                        markdown={detail()!.body}
                        contextMenu={textViewLinkContextMenu({ canOpen: false })}
                        onContextMenuSelect={(event) => handleTextViewLinkContextMenuSelect(event)}
                        styles={{
                          root: { ...resolveReadingTextStyle(theme()), color: theme().colors.text },
                          paragraph: resolveReadingTextStyle(theme()),
                          blockquote: {
                            borderLeftColor: theme().colors.line,
                            color: theme().colors.secondary,
                          },
                          link: { color: theme().colors.accentText },
                          code: {
                            color: theme().colors.text,
                            backgroundColor: theme().surfaces.group.background,
                            borderRadius: resolveThemeNominalRadius(theme(), 4),
                          },
                        }}
                      />
                    </View>
                  </If>

                  <View style={{ height: 1, backgroundColor: theme().colors.lineSoft }} />

                  {/* Activity Timeline */}
                  <View style={{ gap: 12 }}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.body,
                        lineHeight: 20,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: theme().colors.text,
                      }}
                    >
                      {tr('Activity')}
                    </Text>

                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <Icon name="pullRequest" size={14} color={theme().colors.success} />
                      <Text
                        style={{
                          ...resolveMenuDetailTextStyle(theme()),
                          color: theme().colors.secondary,
                        }}
                      >
                        {`${detail()!.author} ${tr('opened this pull request')}`}
                      </Text>
                    </View>

                    <Each of={activity().items} key={(item) => item.id}>
                      {(item) => {
                        const entry = item();
                        const date = () => {
                          const at = item().at;
                          return at === null ? '' : messageDateTime(at);
                        };
                        if (entry.kind === 'merge') {
                          const mergeLabel = () => {
                            const author = item().author;
                            return author
                              ? tr('{author} merged this pull request', { author })
                              : tr('Merged');
                          };
                          return (
                            <View
                              style={{
                                flexDirection: 'row',
                                flexWrap: 'wrap',
                                alignItems: 'center',
                                gap: 8,
                              }}
                            >
                              <Icon name="gitCommit" size={14} color={theme().colors.accentText} />
                              <Text
                                style={{
                                  ...resolveMenuDetailTextStyle(theme()),
                                  color: theme().colors.secondary,
                                }}
                              >
                                {mergeLabel()}
                              </Text>
                              <Text
                                style={{
                                  ...resolveMenuDetailTextStyle(theme()),
                                  color: theme().colors.muted,
                                }}
                              >
                                {date()}
                              </Text>
                            </View>
                          );
                        }
                        if (entry.kind !== 'thread') {
                          const comment = () => item() as typeof entry;
                          const status = computed(() => {
                            const current = comment();
                            return current.kind === 'review'
                              ? reviewStatus(theme(), current.state)
                              : null;
                          });
                          return (
                            <View
                              style={{
                                padding: 12,
                                ...resolveSheetStyle(theme(), { radius: 12 }),
                                gap: 8,
                              }}
                            >
                              <View
                                style={{
                                  flexDirection: 'row',
                                  flexWrap: 'wrap',
                                  alignItems: 'center',
                                  gap: 8,
                                }}
                              >
                                <Icon name="user" size={13} color={theme().colors.secondary} />
                                <Text
                                  style={{
                                    ...resolveMenuDetailTextStyle(theme()),
                                    fontWeight: FONT_WEIGHTS.medium,
                                    color: theme().colors.text,
                                  }}
                                >
                                  {comment().author}
                                </Text>
                                <If when={status() !== null}>
                                  <Text
                                    style={{
                                      ...resolveMenuDetailTextStyle(theme()),
                                      color: status()!.color,
                                    }}
                                  >
                                    {status()!.label}
                                  </Text>
                                </If>
                                <Text
                                  style={{
                                    ...resolveMenuDetailTextStyle(theme()),
                                    color: theme().colors.muted,
                                  }}
                                >
                                  {date()}
                                </Text>
                              </View>
                              <If when={Boolean(comment().body.trim())}>
                                <TextView
                                  selectable
                                  markdown={comment().body}
                                  contextMenu={textViewLinkContextMenu({ canOpen: false })}
                                  onContextMenuSelect={(event) =>
                                    handleTextViewLinkContextMenuSelect(event)
                                  }
                                  styles={{
                                    root: {
                                      ...resolveReadingTextStyle(theme()),
                                      color: theme().colors.text,
                                    },
                                    paragraph: resolveReadingTextStyle(theme()),
                                    blockquote: {
                                      borderLeftColor: theme().colors.line,
                                      color: theme().colors.secondary,
                                    },
                                    link: { color: theme().colors.accentText },
                                    code: {
                                      color: theme().colors.text,
                                      backgroundColor: theme().surfaces.group.background,
                                      borderRadius: resolveThemeNominalRadius(theme(), 4),
                                    },
                                  }}
                                />
                              </If>
                            </View>
                          );
                        }
                        const thread = () => item() as typeof entry;
                        return (
                          <Button
                            emphasis="default"
                            surface="panel"
                            fill={theme().surfaces.sheet.background}
                            accessibilityLabel={thread().path}
                            onPress={() => {
                              focusFilePath.set(thread().path);
                              subTab.set('changes');
                            }}
                            style={{
                              minHeight: 0,
                              padding: 12,
                              ...resolveSheetStyle(theme(), { radius: 12 }),
                              flexDirection: 'column',
                              alignItems: 'stretch',
                              gap: 8,
                            }}
                            focusStyle={resolveFocusRingStyle(theme())}
                          >
                            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                              <Icon name="conversation" size={13} color={sheetText().accent} />
                              <Text
                                style={{
                                  ...resolveMenuDetailTextStyle(theme()),
                                  fontWeight: FONT_WEIGHTS.medium,
                                  color: sheetText().text,
                                }}
                              >
                                {thread().author}
                              </Text>
                              <Text
                                style={[
                                  {
                                    ...codeText(),
                                    fontSize: FONT_SIZES.small,
                                    color: sheetText().muted,
                                    flex: 1,
                                    minWidth: 0,
                                  },
                                  { numberOfLines: 1 },
                                ]}
                              >
                                {`${thread().path}${thread().line ? `:${thread().line}` : ''}`}
                              </Text>
                              <Icon name="arrow" size={12} color={sheetText().muted} />
                            </View>
                            <Text
                              style={[
                                {
                                  ...resolveSecondaryTextStyle(theme()),
                                  color: sheetText().secondary,
                                },
                                { numberOfLines: 3 },
                              ]}
                            >
                              {thread().body}
                            </Text>
                          </Button>
                        );
                      }}
                    </Each>

                    {/* General PR Comment Box */}
                    <View
                      style={{
                        padding: 12,
                        ...resolveSheetStyle(theme(), { radius: 12 }),
                        gap: 8,
                      }}
                    >
                      <Input
                        multiline
                        value={commentDraft()}
                        onChange={({ value }) => {
                          commentError.set('');
                          commentDraft.set(value);
                        }}
                        placeholder={tr('Leave a comment…')}
                        accessibilityLabel={tr('Leave a comment…')}
                        style={{
                          ...resolveReadingTextStyle(theme()),
                          minHeight: 56,
                          maxHeight: 160,
                          color: theme().colors.text,
                        }}
                      />
                      <If when={Boolean(commentError())}>
                        <Text
                          style={{
                            ...resolveMenuDetailTextStyle(theme()),
                            color: sheetText().danger,
                          }}
                        >
                          {commentError()}
                        </Text>
                      </If>
                      <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
                        <Button
                          emphasis="primary"
                          surface="sheet"
                          accessibilityLabel={tr('Comment')}
                          disabled={!commentDraft().trim() || commentSubmitting()}
                          onPress={() => void submitGeneralComment()}
                          style={{
                            ...resolveControlStyle(theme()),
                            minHeight: 28,
                            height: 28,
                            paddingHorizontal: 12,
                            paddingVertical: 0,
                            borderRadius: resolveThemeNominalRadius(theme(), PILL),
                          }}
                          focusStyle={resolveActionFocusStyle(theme())}
                          disabledStyle={resolveDisabledStyle(theme())}
                        >
                          <Text
                            style={{
                              ...resolveSecondaryTextStyle(theme()),
                              color: theme().colors.onAction,
                              fontWeight: FONT_WEIGHTS.medium,
                            }}
                          >
                            {commentSubmitting() ? tr('Submitting…') : tr('Comment')}
                          </Text>
                        </Button>
                      </View>
                    </View>
                  </View>
                </View>

                {/* Right Metadata Column on Wide Stage */}
                <If when={wide()}>
                  <View style={{ width: 184, flexShrink: 0, gap: 16 }}>
                    <View style={{ gap: 4 }}>
                      <Text
                        style={{
                          ...resolveMenuDetailTextStyle(theme()),
                          color: theme().colors.muted,
                        }}
                      >
                        {activity().reviewers.length === 0 ? tr('No reviewers') : tr('Reviewers')}
                      </Text>
                      <Each of={activity().reviewers} key={(login) => login}>
                        {(login) => (
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <Icon name="user" size={12} color={theme().colors.secondary} />
                            <Text
                              style={{
                                ...resolveMenuDetailTextStyle(theme()),
                                color: theme().colors.text,
                              }}
                            >
                              {login()}
                            </Text>
                          </View>
                        )}
                      </Each>
                    </View>
                    <View style={{ height: 1, backgroundColor: theme().colors.lineSoft }} />
                    <View style={{ gap: 4 }}>
                      <Text
                        style={{
                          ...resolveMenuDetailTextStyle(theme()),
                          color: theme().colors.muted,
                        }}
                      >
                        {tr('No checks reported')}
                      </Text>
                      <Text
                        style={{
                          ...codeText(),
                          fontSize: FONT_SIZES.small,
                          color: theme().colors.muted,
                        }}
                      >
                        {detail()!.headSha.slice(0, 7)}
                      </Text>
                    </View>
                  </View>
                </If>
              </View>
            </Scroll>
          </If>
        </If>
      </If>
    </View>
  );
}
