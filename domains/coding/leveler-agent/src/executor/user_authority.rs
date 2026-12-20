//! What the user actually said.
//!
//! A scope declaration may quote only text the user authored. Messages
//! delivered in this execution scope, earlier windows of the same goal and a
//! clarification answer received after the newest message are such sources.
//! Tool results are not: the user's answer reaches the model as the result of
//! `request_user_input`, but the same shape also carries command output, file
//! contents and everything else the agent produced. The runtime therefore
//! keeps the answers it knows a person wrote, with the call that asked, and
//! authorizes a quote against that list instead of against an arbitrary tool
//! result.

use leveler_coding_workflow::quote_is_in_input;

/// One answer a person gave to the model's question, with its provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClarificationAnswer {
    /// Durable identity shared by the requested and answered events.
    pub id: leveler_core::ClarificationId,
    /// The tool call the answer belongs to (empty on rows written before the
    /// request carried its call identity).
    pub call_id: String,
    /// The turn that asked, when the durable row carried one.
    pub turn_id: Option<String>,
    /// The user's words, verbatim.
    pub text: String,
}

/// The text a scope declaration may quote, by source.
pub(crate) struct UserAuthority<'a> {
    /// Every user message delivered in this execution scope, oldest first: the
    /// turn's opening message plus each append that reached the model. A
    /// person's intent can span several messages ("有一个快速发版的 skill",
    /// "你能找到吗？"); the runtime validates that a quote is real and in
    /// scope, and leaves the reading of how the messages relate to the model.
    delivered_inputs: &'a [String],
    /// Verbatim user messages earlier windows of the SAME goal delivered.
    /// A turn boundary does not retire the person's own requirement; the
    /// goal's lineage says where their words still count. Deliberately empty
    /// for a goal-less turn and for `declare_intent`, which authorizes a
    /// lifecycle transition and therefore needs the person's current words.
    goal_lineage: &'a [String],
    /// Answers received after the newest user input. A scope change needs the
    /// user's current words: an answer the newest message may already have
    /// reversed is not current authority, even though it remains what the
    /// person said.
    answers_after_input: &'a [ClarificationAnswer],
}

impl<'a> UserAuthority<'a> {
    pub(crate) fn new(
        delivered_inputs: &'a [String],
        answers_after_input: &'a [ClarificationAnswer],
    ) -> Self {
        Self {
            delivered_inputs,
            goal_lineage: &[],
            answers_after_input,
        }
    }

    /// Add the same goal's earlier-window messages to the quotable set.
    pub(crate) fn with_goal_lineage(mut self, lineage: &'a [String]) -> Self {
        self.goal_lineage = lineage;
        self
    }

    /// Whether a scope-operation quote is the user's own current text: from a
    /// message delivered in this execution scope, an earlier window of the
    /// same goal, or an answer received after the newest one. Answers given
    /// before the newest message are absent for the same current-words reason.
    pub(crate) fn authorizes_scope_change(&self, quote: &str) -> bool {
        self.delivered_inputs_authorize(quote)
            || self.goal_lineage_authorizes(quote)
            || self
                .answers_after_input
                .iter()
                .any(|answer| quote_is_in_input(quote, &answer.text))
    }

    fn goal_lineage_authorizes(&self, quote: &str) -> bool {
        self.goal_lineage
            .iter()
            .any(|text| quote_is_in_input(quote, text))
    }

    /// Every text a scope change may cite, in the same newest-first priority.
    pub(crate) fn scope_change_texts(&self) -> Vec<&str> {
        let mut texts: Vec<&str> = self
            .answers_after_input
            .iter()
            .rev()
            .map(|answer| answer.text.as_str())
            .collect();
        texts.extend(self.delivered_inputs.iter().rev().map(String::as_str));
        texts.extend(self.goal_lineage.iter().rev().map(String::as_str));
        texts
    }

    /// Whether `new_quote` is user words newer than the message that
    /// declared a requirement, so it can authorize lowering that obligation.
    ///
    /// A message can authorize additions anywhere in this goal, but lowering
    /// or retiring an owed requirement needs words spoken after the declaring
    /// message. Another clause of the same message is not a new instruction:
    /// accepting it would let a model quote the text that created the
    /// requirement to delete it. Earlier windows are also not newer, and a
    /// quote absent from this execution's own words cannot be proven newer.
    pub(crate) fn authorizes_scope_weakening(
        &self,
        declaring_quote: &str,
        new_quote: &str,
    ) -> bool {
        let declaring_quote = declaring_quote.trim();
        let new_quote = new_quote.trim();
        if declaring_quote.is_empty() || new_quote.is_empty() {
            return false;
        }
        let sources: Vec<&str> = self
            .delivered_inputs
            .iter()
            .map(String::as_str)
            .chain(
                self.answers_after_input
                    .iter()
                    .map(|answer| answer.text.as_str()),
            )
            .collect();
        if let Some(declared_at) = sources
            .iter()
            .rposition(|text| quote_is_in_input(declaring_quote, text))
        {
            return sources
                .iter()
                .skip(declared_at + 1)
                .any(|text| quote_is_in_input(new_quote, text));
        }
        sources
            .iter()
            .any(|text| quote_is_in_input(new_quote, text))
            && self
                .goal_lineage
                .iter()
                .any(|text| quote_is_in_input(declaring_quote, text))
    }

    fn delivered_inputs_authorize(&self, quote: &str) -> bool {
        self.delivered_inputs
            .iter()
            .any(|text| quote_is_in_input(quote, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_string()).collect()
    }

    fn answer(text: &str) -> ClarificationAnswer {
        ClarificationAnswer {
            id: leveler_core::ClarificationId::new("c1"),
            call_id: "call-1".into(),
            turn_id: Some("t1".into()),
            text: text.into(),
        }
    }

    #[test]
    fn only_a_current_answer_changes_scope() {
        let delivered = inputs(&["继续"]);
        // The answer predates the newest message ("继续"). It remains a real
        // message but a scope change needs words that are current.
        let authority = UserAuthority::new(&delivered, &[]);
        assert!(!authority.authorizes_scope_change("外链 URL 字段"));
        // Text the user never typed is unauthorized everywhere.
        assert!(!authority.authorizes_scope_change("内网对象存储"));
    }

    #[test]
    fn an_answer_received_after_the_newest_input_authorizes_a_scope_change() {
        let answers = vec![answer("标题字段使用英文")];
        let delivered = inputs(&["继续"]);
        let authority = UserAuthority::new(&delivered, &answers);
        assert!(authority.authorizes_scope_change("标题字段使用英文"));
    }

    #[test]
    fn skipped_or_absent_answers_are_not_authority() {
        // The loader only produces answered rows with text; an empty list is
        // what a skip or an unattended run leaves behind.
        let delivered = inputs(&["继续"]);
        let authority = UserAuthority::new(&delivered, &[]);
        assert!(!authority.authorizes_scope_change("媒体来源：外链 URL 字段"));
    }

    /// An answer given before the user's newest message is not authority to
    /// change scope after it. The user chose "外链 URL" through a question,
    /// then replaced it in a normal message: the newest message governs, so a
    /// quote that exists only in the older answer must not amend the
    /// requirement back.
    #[test]
    fn an_answer_from_before_the_newest_input_cannot_authorize_a_scope_change() {
        let new = ClarificationAnswer {
            id: leveler_core::ClarificationId::new("c2"),
            call_id: "call-2".into(),
            turn_id: Some("t1".into()),
            text: "改用文件上传".into(),
        };
        let delivered = inputs(&["改为文件上传，不再使用之前的来源方案"]);
        let authority = UserAuthority::new(&delivered, std::slice::from_ref(&new));
        assert!(
            !authority.authorizes_scope_change("外链 URL 字段"),
            "the answer predates the newest message and cannot reverse it"
        );
        assert!(authority.authorizes_scope_change("文件上传"));
    }

    /// A person's intent can span consecutive messages. The runtime validates
    /// that the quoted words are real and belong to this execution scope; how
    /// the messages refine or correct each other is the model's reading, not a
    /// keyword rule here.
    #[test]
    fn an_older_message_in_the_same_scope_is_the_users_own_text() {
        let delivered = inputs(&["有一个快速发版的 skill", "你能找到吗？"]);
        let authority = UserAuthority::new(&delivered, &[]);
        assert!(authority.authorizes_scope_change("快速发版"));
        assert!(authority.authorizes_scope_change("你能找到吗"));
        assert!(!authority.authorizes_scope_change("删除生产数据库"));
    }

    /// A goal outlives a turn: the person's own requirement stated in an
    /// earlier window is still theirs to cite. The lineage is goal-scoped, so
    /// text no goal delivered is still refused.
    #[test]
    fn an_earlier_window_of_the_same_goal_is_scope_authority() {
        let delivered = inputs(&["补充：测试必须覆盖 multiply(6, 7) == 42"]);
        let lineage = inputs(&["为项目准备 0.2.0 发布：更新 README 与 CHANGELOG"]);
        let authority = UserAuthority::new(&delivered, &[]).with_goal_lineage(&lineage);
        assert!(authority.authorizes_scope_change("0.2.0 发布"));
        assert!(!authority.authorizes_scope_change("删除生产数据库"));
        // The current window's own message is still authority.
        assert!(authority.authorizes_scope_change("multiply(6, 7) == 42"));
    }

    /// The projection used for span resolution accepts exactly the sources
    /// the quote check accepts: current-window messages, the same goal's
    /// earlier windows, and answers received after the newest message.
    #[test]
    fn span_sources_match_the_quote_checks() {
        let delivered = inputs(&["继续"]);
        let lineage = inputs(&["先不要发版"]);
        let answer = answer("频道使用 beta");
        let answers = vec![answer.clone()];
        let authority = UserAuthority::new(&delivered, &answers).with_goal_lineage(&lineage);
        let scope = authority.scope_change_texts();
        assert!(scope.contains(&"继续"));
        assert!(scope.contains(&"先不要发版"));
        assert!(scope.contains(&"频道使用 beta"));
    }

    #[test]
    fn weakening_requires_user_words_newer_than_the_declaration() {
        let message = "运行 go test -json -count=1 并确认至少一个非跳过用例实际执行且通过";
        let delivered = inputs(&[message]);
        let authority = UserAuthority::new(&delivered, &[]);
        assert!(
            !authority.authorizes_scope_weakening(message, "确认至少一个非跳过用例实际执行且通过"),
            "another clause of the declaring message is not new authority"
        );
        assert!(
            !authority.authorizes_scope_weakening("运行 go test -json -count=1", message),
            "the declaring words cannot authorize their own removal"
        );
    }

    #[test]
    fn a_later_user_message_authorizes_a_weakening() {
        let declared = "运行 go test -json -count=1 并确认至少一个非跳过用例实际执行且通过";
        let delivered = inputs(&[declared, "不用确认用例了，只要求命令退出成功"]);
        let authority = UserAuthority::new(&delivered, &[]);
        assert!(
            authority.authorizes_scope_weakening(declared, "不用确认用例了，只要求命令退出成功")
        );
        assert!(!authority.authorizes_scope_weakening(declared, "运行 go test -json -count=1"));
    }

    #[test]
    fn an_earlier_window_cannot_authorize_a_weakening() {
        let delivered = inputs(&["继续"]);
        let lineage = inputs(&[
            "运行 go test -json -count=1 并确认至少一个非跳过用例实际执行且通过",
            "只要求退出成功",
        ]);
        let authority = UserAuthority::new(&delivered, &[]).with_goal_lineage(&lineage);
        assert!(
            !authority.authorizes_scope_weakening(
                "运行 go test -json -count=1 并确认至少一个非跳过用例实际执行且通过",
                "只要求退出成功"
            ),
            "an old message is still quotable for additions, not for lowering an obligation"
        );
        let declared = "运行 go test -json -count=1 并确认至少一个非跳过用例实际执行且通过";
        let lineage = inputs(&[declared]);
        let changed_delivered = inputs(&[declared, "不再要求确认用例"]);
        let changed = UserAuthority::new(&changed_delivered, &[]).with_goal_lineage(&lineage);
        assert!(changed.authorizes_scope_weakening(declared, "不再要求确认用例"));
    }

    #[test]
    fn a_clarification_answer_after_the_declaration_authorizes_a_weakening() {
        let declared = "运行 go test -json -count=1 并确认至少一个非跳过用例实际执行且通过";
        let delivered = inputs(&[declared]);
        let answers = vec![answer("只看退出码就行")];
        let authority = UserAuthority::new(&delivered, &answers);
        assert!(authority.authorizes_scope_weakening(declared, "只看退出码就行"));
    }
}
