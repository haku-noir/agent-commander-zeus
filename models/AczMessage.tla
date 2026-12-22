----------------------------- MODULE AczMessage -----------------------------
(***************************************************************************)
(* 依頼・質問の段階と、催促、返信なし、止まったことの知らせのモデル。       *)
(* docs/DETAIL.md 5 章の M1〜M7。Turn は「始まる」「終わる」の二つに縮める。 *)
(* （Turn の中の細かい動きは AczTurn で調べる）                             *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
  Threads,      \* スレッド。"A" に、利用者の入力が初めに一つ届く
  ReqPairs,     \* 依頼を送れる組 <<送り手, 受け手>>
  AskPairs,     \* 質問を送れる組
  MaxMsg,       \* 新しく送るメッセージの数の上限
  MaxBad,       \* 途中で止まる Turn の数の上限
  MaxAsk,       \* 利用者に判断を求める数の上限（WMH の問い、許可）
  Accepts,      \* 文章を添えて引き受ける返信と、取り下げを入れるか
  MaxGone,      \* 利用者が会話を消すか保管する、または待ちの入力を取り下げる数の上限
  Limit,        \* 進みのない往復の上限
  Bug           \* わざと外す決まりの集まり。{} なら設計のとおり

VARIABLES
  msgs,         \* メッセージの列
  inbox,        \* 待ちの Turn に入っている入力
  run,          \* 応答中か
  holds,        \* 止めている理由（ここでは "loop" だけ）
  cnt,          \* 組ごとの、進みのないやり取りの数
  bad,          \* 途中で止まった回数
  ask,          \* 利用者の答えを待っているか
  nask,         \* 利用者に判断を求めた回数
  gone,         \* 消したか保管した会話
  okend,        \* 直前の Turn が、完了で終わったか
  ndrop,        \* 利用者が待ちの入力を取り下げた回数
  told          \* 利用者に知らせたか

vars == <<msgs, inbox, run, holds, cnt, bad, ask, nask, gone, okend, ndrop, told>>
per  == <<ask, nask, gone, okend, ndrop>>

Ids    == DOMAIN msgs
Open(m) == msgs[m].stage # "done"
\* 番を持つ側と、待っている側
Holder(m) == IF msgs[m].stage = "send" THEN msgs[m].from ELSE msgs[m].to
Waiter(m) == IF msgs[m].stage = "send" THEN msgs[m].to ELSE msgs[m].from
Pair(a, b) == {a, b}
Pairs == {{a, b} : a, b \in Threads}

Init ==
  /\ msgs = <<>>
  /\ inbox = [t \in Threads |-> IF t = "A" THEN {<<"user", 0>>} ELSE {}]
  /\ run = [t \in Threads |-> FALSE]
  /\ holds = [t \in Threads |-> {}]
  /\ cnt = [p \in Pairs |-> 0]
  /\ bad = 0
  /\ ask = [t \in Threads |-> FALSE]
  /\ nask = 0
  /\ gone = {}
  /\ okend = [t \in Threads |-> FALSE]
  /\ ndrop = 0
  /\ told = FALSE

\* 相手の待ちに入れる。往復が上限に達していれば、入れたうえで相手を止め、利用者に知らせる
Put(ib, to, tok) == [ib EXCEPT ![to] = @ \cup {tok}]
Count(a, b) ==
  LET p == Pair(a, b) IN
  /\ cnt' = [cnt EXCEPT ![p] = IF @ > Limit THEN @ ELSE @ + 1]
  /\ IF cnt[p] >= Limit /\ "no_limit" \notin Bug
     THEN holds' = [holds EXCEPT ![b] = @ \cup {"loop"}] /\ told' = TRUE
     ELSE UNCHANGED <<holds, told>>

Start(t) ==
  /\ inbox[t] # {} /\ ~run[t] /\ holds[t] = {} /\ t \notin gone
  /\ run' = [run EXCEPT ![t] = TRUE]
  /\ inbox' = [inbox EXCEPT ![t] = {}]
  /\ msgs' = [m \in Ids |-> IF <<"new", m>> \in inbox[t] THEN [msgs[m] EXCEPT !.seen = TRUE] ELSE msgs[m]]
  /\ UNCHANGED <<holds, cnt, bad, told, per>>

--------------------------------------------------------------------------
\* 応答中にエージェントが行うこと。どれも行わずに終わることもある
SendNew(a, b, k) ==                                              \* M1
  /\ run[a] /\ Len(msgs) < MaxMsg /\ b \notin gone
  /\ \A m \in Ids : ~(msgs[m].from = a /\ msgs[m].to = b /\ msgs[m].kind = k /\ Open(m))
  /\ msgs' = Append(msgs, [kind |-> k, from |-> a, to |-> b, stage |-> "recv",
                           seen |-> FALSE, rem |-> FALSE, sil |-> FALSE, hlt |-> FALSE, acc |-> FALSE])
  /\ inbox' = Put(inbox, b, <<"new", Len(msgs) + 1>>)
  /\ Count(a, b)
  /\ UNCHANGED <<run, bad, per>>

\* 番が替わると、催促と知らせの印を戻す
Turned(m, s) == [msgs EXCEPT ![m].stage = s, ![m].rem = FALSE, ![m].sil = FALSE, ![m].hlt = FALSE]

ReplyDone(t, m) ==                                               \* M2 結果、答え、断り
  /\ run[t] /\ msgs[m].to = t /\ msgs[m].seen /\ msgs[m].stage = "recv"
  /\ msgs' = Turned(m, "done")
  /\ inbox' = Put(inbox, msgs[m].from, <<"reply", m>>)
  /\ Count(t, msgs[m].from)
  /\ UNCHANGED <<run, bad, per>>
ReplyAsk(t, m) ==                                                \* M2 質問を返す
  /\ run[t] /\ msgs[m].to = t /\ msgs[m].seen /\ msgs[m].stage = "recv" /\ msgs[m].kind = "request"
  /\ msgs' = Turned(m, "send")
  /\ inbox' = Put(inbox, msgs[m].from, <<"ask", m>>)
  /\ Count(t, msgs[m].from)
  /\ UNCHANGED <<run, bad, per>>
Accept(t, m) ==                                                  \* M2 文章を添えて引き受ける。番は変わらない
  /\ Accepts /\ run[t] /\ msgs[m].to = t /\ msgs[m].seen /\ msgs[m].stage = "recv"
  /\ msgs[m].kind = "request" /\ ~msgs[m].acc
  /\ msgs' = [msgs EXCEPT ![m].acc = TRUE]
  /\ inbox' = Put(inbox, msgs[m].from, <<"acc", m>>)
  /\ Count(t, msgs[m].from)
  /\ UNCHANGED <<run, bad, per>>
AnswerBack(t, m) ==                                              \* 返された質問に答える
  /\ run[t] /\ msgs[m].from = t /\ msgs[m].stage = "send"
  /\ msgs' = Turned(m, "recv")
  /\ inbox' = Put(inbox, msgs[m].to, <<"ans", m>>)
  /\ Count(t, msgs[m].to)
  /\ UNCHANGED <<run, bad, per>>

\* 取り下げる。相手がまだ受け取っていなければ入力を外し、受け取った後なら知らせる
Closed(ib, M) ==   \* M の全部を終わりにしたときの、待ちの入力。待つ側か、受け取った側に知らせる
  [u \in Threads |-> (ib[u] \ {<<"new", m>> : m \in M})
                     \cup {<<"end", m>> : m \in {x \in M : msgs[x].from = u \/ (msgs[x].to = u /\ msgs[x].seen)}}]
Withdraw(a, m) ==                                                \* M6
  /\ Accepts /\ run[a] /\ msgs[m].from = a /\ Open(m)
  /\ msgs' = Turned(m, "done")
  /\ inbox' = [Closed(inbox, {m}) EXCEPT ![a] = inbox[a]]
  /\ Count(a, msgs[m].to)
  /\ UNCHANGED <<run, bad, per>>
\* 利用者が会話を消すか保管する。送ったものは取り下げ、受けたものは断りとして扱う
Remove(t) ==
  /\ Cardinality(gone) + ndrop < MaxGone /\ t \notin gone /\ ~run[t]
  /\ gone' = gone \cup {t}
  /\ LET M == {m \in Ids : Open(m) /\ t \in {msgs[m].from, msgs[m].to}} IN
     IF "gone_silent" \in Bug THEN UNCHANGED msgs /\ inbox' = [inbox EXCEPT ![t] = {}]
     ELSE /\ msgs' = [m \in Ids |-> IF m \in M THEN [msgs[m] EXCEPT !.stage = "done"] ELSE msgs[m]]
          /\ inbox' = [Closed(inbox, M) EXCEPT ![t] = {}]
  /\ ask' = [ask EXCEPT ![t] = FALSE]
  /\ UNCHANGED <<run, holds, cnt, bad, nask, okend, ndrop, told>>
\* 利用者が、待ちの入力を取り下げる。依頼か質問なら、断りとして扱う
UserDrop(t, k) ==
  /\ Cardinality(gone) + ndrop < MaxGone /\ ndrop' = ndrop + 1
  /\ IF k[1] = "new" /\ "drop_silent" \notin Bug
     THEN /\ msgs' = Turned(k[2], "done")
          /\ inbox' = [inbox EXCEPT ![t] = @ \ {k}, ![msgs[k[2]].from] = @ \cup {<<"end", k[2]>>}]
     ELSE UNCHANGED msgs /\ inbox' = [inbox EXCEPT ![t] = @ \ {k}]
  /\ UNCHANGED <<run, holds, cnt, bad, told, ask, nask, gone, okend>>
\* 利用者に判断を求める。答えが来るとは限らない
AskPerson(t) ==
  /\ run[t] /\ nask < MaxAsk /\ ~ask[t]
  /\ ask' = [ask EXCEPT ![t] = TRUE] /\ nask' = nask + 1
  /\ UNCHANGED <<msgs, inbox, run, holds, cnt, bad, gone, okend, ndrop, told>>
AnswerPerson(t) ==
  /\ ask[t] /\ ask' = [ask EXCEPT ![t] = FALSE]
  /\ inbox' = IF "drop_answer" \in Bug THEN inbox ELSE Put(inbox, t, <<"person", 0>>)
  /\ UNCHANGED <<msgs, run, holds, cnt, bad, nask, gone, okend, ndrop, told>>

--------------------------------------------------------------------------
\* Turn の後始末。t が番を持つ、終わっていないメッセージ
Mine(t) == {m \in Ids : /\ Open(m) /\ Holder(m) = t /\ (msgs[m].stage = "recv" => msgs[m].seen)
                        /\ ("receiver_only" \in Bug => msgs[m].stage = "recv")}
\* t が、m のほかに待っている相手
WaitsFor(t, m) == {Holder(w) : w \in {x \in Ids \ {m} : Open(x) /\ Waiter(x) = t}}
Idle(t, m) ==
  LET direct == msgs[m].kind = "question" \/ msgs[m].stage = "send"    \* 尋ねられたことへの答え
      others == IF direct /\ "old_question_rule" \notin Bug THEN WaitsFor(t, m) \ {Waiter(m)} ELSE WaitsFor(t, m)
  IN others = {} /\ (~ask[t] \/ "ask_ignored" \in Bug)

\* 直前の Turn が途中で止まり、この番について知らせてある（M5）なら、催促しない
Halted(t, m) == ~okend[t] /\ (msgs[m].hlt \/ "ok_only" \in Bug)
Due(t)    == {m \in Mine(t) : Idle(t, m) /\ ~Halted(t, m)}
Remind(t) == {m \in Due(t) : ~msgs[m].rem}                       \* M3
Silent(t) == {m \in Due(t) : msgs[m].rem /\ ~msgs[m].sil}        \* M4
\* 催促と返信なしの知らせ。r を催促し、s を待つ側に知らせる
Tell(t, r, s) ==
  /\ msgs' = [m \in Ids |-> IF m \in r THEN [msgs[m] EXCEPT !.rem = TRUE]
                            ELSE IF m \in s THEN [msgs[m] EXCEPT !.sil = TRUE] ELSE msgs[m]]
  /\ inbox' = [u \in Threads |-> inbox[u] \cup (IF u = t THEN {<<"remind", m>> : m \in r} ELSE {})
                                 \cup {<<"silent", m>> : m \in {x \in s : Waiter(x) = u}}]
AtEnd == "end_only" \in Bug         \* 前の決まり：Turn が終わった瞬間だけに見る
EndOk(t) ==
  /\ run[t] /\ run' = [run EXCEPT ![t] = FALSE] /\ okend' = [okend EXCEPT ![t] = TRUE]
  /\ IF AtEnd /\ inbox[t] = {}
     THEN Tell(t, {m \in Mine(t) : Idle(t, m) /\ ~msgs[m].rem}, {m \in Mine(t) : Idle(t, m) /\ msgs[m].rem /\ ~msgs[m].sil})
     ELSE UNCHANGED <<msgs, inbox>>
  /\ UNCHANGED <<holds, cnt, bad, told, ask, nask, gone, ndrop>>
\* M3、M4。Turn の終わりに限らず、実行係が DB を見るたびに確かめる
Ready(t) == /\ ~AtEnd /\ ~run[t] /\ inbox[t] = {} /\ t \notin gone
            /\ Remind(t) \cup Silent(t) # {}
Check(t) == /\ Ready(t) /\ Tell(t, Remind(t), Silent(t))
            /\ UNCHANGED <<run, holds, cnt, bad, told, per>>
EndBad(t) ==                                                     \* M5
  /\ run[t] /\ bad < MaxBad /\ bad' = bad + 1 /\ okend' = [okend EXCEPT ![t] = FALSE]
  /\ run' = [run EXCEPT ![t] = FALSE]
  /\ IF "no_halt_notice" \in Bug THEN UNCHANGED <<msgs, inbox>>
     ELSE /\ msgs' = [m \in Ids |-> IF m \in Mine(t) THEN [msgs[m] EXCEPT !.hlt = TRUE] ELSE msgs[m]]
          /\ inbox' = [u \in Threads |-> inbox[u] \cup {<<"halt", m>> : m \in {x \in Mine(t) : Waiter(x) = u}}]
  /\ UNCHANGED <<holds, cnt, told, ask, nask, gone, ndrop>>

Quiet == \A t \in Threads : ~run[t] /\ (inbox[t] = {} \/ holds[t] # {})
\* 互いに待つ輪。M7
Reach1(S) == S \cup UNION {{Holder(w) : w \in {x \in Ids : Open(x) /\ Waiter(x) = u}} : u \in S}
Next1(t)  == {Holder(w) : w \in {x \in Ids : Open(x) /\ Waiter(x) = t}}
InCycle(t) == t \in Reach1(Reach1(Reach1(Next1(t))))
FindCycle ==
  /\ "no_cycle" \notin Bug /\ ~told /\ Quiet /\ \E t \in Threads : InCycle(t)
  /\ told' = TRUE
  /\ UNCHANGED <<msgs, inbox, run, holds, cnt, bad, per>>

Next ==
  \/ \E t \in Threads : \/ Start(t) \/ EndOk(t) \/ EndBad(t) \/ Check(t)
                        \/ AskPerson(t) \/ AnswerPerson(t) \/ Remove(t)
                        \/ \E k \in inbox[t] : UserDrop(t, k)
                        \/ \E m \in Ids : ReplyDone(t, m) \/ ReplyAsk(t, m) \/ AnswerBack(t, m) \/ Accept(t, m) \/ Withdraw(t, m)
  \/ \E p \in ReqPairs : SendNew(p[1], p[2], "request")
  \/ \E p \in AskPairs : SendNew(p[1], p[2], "question")
  \/ FindCycle

Fair == /\ \A t \in Threads : WF_vars(Start(t)) /\ WF_vars(EndOk(t) \/ EndBad(t)) /\ WF_vars(Check(t))
        /\ WF_vars(FindCycle)
Spec == Init /\ [][Next]_vars /\ Fair

--------------------------------------------------------------------------
\* 誰にも知らせずに止まらない。止まった場面で終わっていないものがあれば、
\* それをたどった先に、知らせ済みのものがあるか、利用者に知らせてある
Told(m) == msgs[m].sil \/ msgs[m].hlt
Blocks(S) == S \cup {w \in Ids : Open(w) /\ \E m \in S : Waiter(w) = Holder(m)}
Chain(m) == Blocks(Blocks(Blocks({m})))
Stuck == Quiet /\ ~ENABLED FindCycle /\ \A t \in Threads : ~Ready(t)
\* 利用者の答えを待つ Thread が先にいるときは、その問いが「あなたの番」に出ている
NoSilentStop == Stuck => \A m \in Ids : Open(m) => told \/ \E w \in Chain(m) : Told(w) \/ ask[Holder(w)]
\* 利用者の答えは、求めた Thread に必ず届く（待ちに入るか、届いた後の Turn が動く）
AnswerArrives == [][\A t \in Threads : (ask[t] /\ ~ask'[t] /\ t \notin gone') => <<"person", 0>> \in inbox'[t]]_vars
\* 番を持つ側の Turn が途中で止まったら、待つ側に知らせる
HaltTold == [][\A t \in Threads : (run[t] /\ ~run'[t] /\ ~okend'[t]) => \A m \in Mine(t) : <<"halt", m>> \in inbox'[Waiter(m)]]_vars
\* 利用者の答えを待つ間は、催促しない
NoNag == [][\A m \in Ids : (~msgs[m].rem /\ msgs'[m].rem) => ~ask[Holder(m)]]_vars

\* 催促は番ごとに一度、返信なしの知らせは催促の後だけ
ACZ13 == \A m \in Ids : msgs[m].sil => msgs[m].rem
Once  == [][\A m \in Ids : /\ (msgs[m].rem /\ msgs'[m].stage = msgs[m].stage) => msgs'[m].rem
                           /\ (msgs[m].sil /\ msgs'[m].stage = msgs[m].stage) => msgs'[m].sil]_vars
\* 進みのない往復は止まる
ACZ14 == <>[]Quiet
=============================================================================
