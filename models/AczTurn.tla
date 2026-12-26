------------------------------ MODULE AczTurn ------------------------------
(***************************************************************************)
(* ACZ の Turn と配送のモデル。docs/DETAIL.md の 4 章（T1〜T15）と、         *)
(* 5 章のうち依頼と返信（M1、M2）を写す。巻き戻し（T16）も写す。            *)
(* スレッド A が依頼する側、B が受ける側。A は u1 の応答中に依頼 req を送り、*)
(* B は req の応答中に返信 rep を返す。                                     *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
  Users,       \* 利用者が A に送る入力。"u1" を含む
  MaxCrash,    \* サーバーが落ちる回数の上限
  MaxStop,     \* 利用者が止める回数の上限
  Extra,       \* 応答中に差し込む入力。{}、{"ux"}、{"ux", "uy"} のどれか
  MaxSelf,     \* プロバイダが自分から応答を始める回数の上限
  MaxResend,   \* 利用者が「もう一度送る」を選ぶ回数の上限
  MaxDrop,     \* 利用者が待ちの入力を取り下げる回数の上限
  MaxCarry,    \* 差し込みが読まれずに応答が終わることがあるか（0 か 1）
  MaxFail,     \* 書けなかったか、書けたか分からない回数の上限
  MaxLimit,    \* 利用上限で応答が終わる回数の上限（0 か 1）
  MaxRewind,   \* 利用者が巻き戻す回数の上限（0 か 1）
  Bug          \* わざと誤らせる箇所。"none" なら設計のとおり

VARIABLES
  turns,       \* スレッドごとの Turn の列。番号は並びの位置
  holds,       \* スレッドごとの、止めている理由
  up,          \* サーバーが動いているか
  steer,       \* 差し込む入力ごとの様子
  used,        \* 回数の記録
  pend,        \* 保存したが、まだ相手の待ちに入れていないメッセージ（誤らせた版だけで使う）
  wake,        \* 実行係を起こす合図（誤らせた版だけで使う）
  got, again,  \* 確かめるための値。プロバイダに届いた回数と、送り直したか、もう一度届けると決めた回数
  read         \* 確かめるための値。プロバイダが「始めた」と知らせた入力

vars == <<turns, holds, up, steer, used, pend, wake, got, again, read>>

Threads == {"A", "B"}
Go      == IF MaxLimit > 0 THEN {"go"} ELSE {}   \* 上限の後に、ACZ が作る「再開」の入力
Inputs  == Users \cup {"req", "rep"} \cup Extra \cup Go
First   == Inputs \ {"req"}      \* 次に送る Turn に入れるもの。依頼は後ろ

\* prep は、組み立てた文章に入っている入力。空なら準備していない。
\* sep は、入力ごとに番号が違うこと（読まれなかった差し込みを引き継いだ Turn）
\* re は、利用者が送り直した入力（T11）と、巻き戻しでもう一度届ける入力（T16）。空でない Turn は、ほかの待ちより先に
\* 送る。その入力を後で取り下げても変わらない
\* un は、巻き戻しで取り消した印
New(ins)  == [st |-> "waiting", ins |-> ins, prep |-> {}, ack |-> FALSE,
              wrote |-> FALSE, retried |-> FALSE, sep |-> FALSE, re |-> {}, un |-> FALSE]
Again(ins) == [New(ins) EXCEPT !.re = ins]
Ended     == {"completed", "interrupted"}
Has(t, s) == \E n \in DOMAIN turns[t] : turns[t][n].st = s
Sent(t)   == {n \in DOMAIN turns[t] : turns[t][n].st = "sent"}
Min(S)    == CHOOSE x \in S : \A y \in S : x <= y
Max(S)    == CHOOSE x \in S : \A y \in S : x >= y
AllIns(t) == UNION {turns[t][n].ins : n \in DOMAIN turns[t]}

\* 待ちの Turn の集まり S のうち、最初に送るものと、最後に送るもの。送り直した Turn が先で、
\* その中と残りは、番号の順
Resent(ts, S) == {n \in S : ts[n].re # {}}
Next1(ts, S)  == IF Resent(ts, S) # {} /\ Bug # "resend_last" THEN Min(Resent(ts, S)) ELSE Min(S)
Last1(ts, S)  == IF S \ Resent(ts, S) # {} THEN Max(S \ Resent(ts, S)) ELSE Max(S)

\* 入れる先を決めて、入力を待ちの Turn に入れる（T1）。
Place(ts, i) ==
  LET open == {n \in DOMAIN ts : /\ ts[n].st = "waiting" /\ ts[n].prep = {}
                                 /\ (i = "req" => "req" \notin ts[n].ins)}
  IN IF open = {} THEN Append(ts, New({i}))
     ELSE LET n == IF i \in First THEN Next1(ts, open) ELSE Last1(ts, open)
          IN [ts EXCEPT ![n].ins = @ \cup {i}]

Init ==
  /\ turns = [t \in Threads |-> <<>>]
  /\ holds = [t \in Threads |-> {}]
  /\ up = TRUE
  /\ steer = [x \in Extra |-> [st |-> "none", at |-> 0]]
  /\ used = [crash |-> 0, stop |-> 0, self |-> 0, resend |-> 0, drop |-> 0,
              fail |-> 0, limit |-> 0, owed |-> {}, arrived |-> {}, gone |-> {},
              rewind |-> 0, from |-> 0, rew |-> {}]  \* from は依頼を書いた A の Turn、rew は巻き戻しで会話から外れた入力
  /\ pend = {}
  /\ wake = [t \in Threads |-> FALSE]
  /\ got = [i \in Inputs |-> 0]
  /\ again = [i \in Inputs |-> 0]
  /\ read = {}

Signal(t) == wake' = [wake EXCEPT ![t] = TRUE]

--------------------------------------------------------------------------
\* T1 利用者の入力が届く。「停止した」は、利用者の次の入力で外れる
Arrive(i) ==
  /\ up /\ i \in Users \ used.arrived
  /\ turns' = [turns EXCEPT !["A"] = Place(@, i)]
  /\ holds' = [holds EXCEPT !["A"] = @ \ {"stopped"}]
  /\ used' = [used EXCEPT !.arrived = @ \cup {i}]
  /\ Signal("A")
  /\ UNCHANGED <<up, steer, pend, got, again, read>>

Startable(t) ==
  /\ up
  /\ Sent(t) = {}
  /\ IF Bug = "ignore_unknown" THEN holds[t] \subseteq {"undecided"} ELSE holds[t] = {}

Prepared(t) == {n \in DOMAIN turns[t] : turns[t][n].st = "waiting" /\ turns[t][n].prep # {}}

\* T2 準備する
Prepare(t) ==
  LET w == {n \in DOMAIN turns[t] : turns[t][n].st = "waiting"} IN
  /\ Startable(t) /\ w # {} /\ Prepared(t) = {}
  /\ Bug = "signal_only" => wake[t]
  /\ LET n == Next1(turns[t], w) IN turns' = [turns EXCEPT ![t][n].prep = turns[t][n].ins]
  /\ UNCHANGED <<holds, up, steer, used, pend, wake, got, again, read>>

\* 誤らせた版：合図を受けて見に行ったが、始められなかったので合図を捨てる
LoseSignal(t) ==
  /\ Bug = "signal_only" /\ wake[t] /\ up /\ ~Startable(t)
  /\ wake' = [wake EXCEPT ![t] = FALSE]
  /\ UNCHANGED <<turns, holds, up, steer, used, pend, got, again, read>>

\* 準備を外す。停止と、自分から始まる応答と、送り直しの後は、準備の初めの確かめ直しからやり直す
NoPrep(ts) == [n \in DOMAIN ts |-> IF ts[n].st = "waiting" THEN [ts[n] EXCEPT !.prep = {}] ELSE ts[n]]
Deliver(ins, d) == got' = [i \in Inputs |-> IF i \in ins THEN got[i] + d ELSE got[i]]

\* T3 送ると決めて保存する
Commit(t) ==
  /\ Startable(t)
  /\ \E n \in Prepared(t) :
       /\ Bug = "write_first" => turns[t][n].wrote
       /\ turns' = [turns EXCEPT ![t][n].st = "sent", ![t][n].ack = FALSE,
                              ![t][n].sep = FALSE]   \* 送り直すときは、一つの文章、一つの番号
  /\ used' = [used EXCEPT !.owed = @ \ {t}]   \* 会話が先へ進んだので、上限の続きは作らない
  /\ UNCHANGED <<holds, up, steer, pend, wake, got, again, read>>

\* T4 書き込む。DB は変わらない（wrote は確かめるための値）
Write(t) ==
  /\ up
  /\ \E n \in (IF Bug = "write_first" THEN Prepared(t) ELSE Sent(t)) :
       /\ ~turns[t][n].wrote
       /\ turns' = [turns EXCEPT ![t][n].wrote = TRUE]
       /\ Deliver(turns[t][n].prep, 1)
  /\ UNCHANGED <<holds, up, steer, used, pend, wake, again, read>>

\* T4・T8 書こうとしたが、1 バイトも書けなかったと分かった。待ちに戻す。
\* 誤らせた版：書けたか分からないときも、書けなかったことにして戻す
WriteFails(t) ==
  /\ up /\ used.fail < MaxFail
  /\ \E n \in Sent(t) :
       /\ ~turns[t][n].wrote
       /\ turns' = [turns EXCEPT ![t][n].st = "waiting", ![t][n].prep = {}]
       /\ IF Bug = "unclear_returns" THEN Deliver(turns[t][n].prep, 1) ELSE UNCHANGED got
  /\ used' = [used EXCEPT !.fail = @ + 1]
  /\ Signal(t)
  /\ UNCHANGED <<holds, up, steer, pend, again, read>>

\* T7 書けたか分からないまま、プロセスが終わった。受領の知らせがなければ、不明にする。
\* 差し込みを引き継いだ Turn は、書いていないので当たらない
Unsure(t) ==
  /\ up /\ used.fail < MaxFail
  /\ \E n \in Sent(t) :
       /\ turns[t][n].wrote /\ ~turns[t][n].ack /\ ~turns[t][n].sep
       /\ turns' = [turns EXCEPT ![t][n].st = IF Bug = "unsure_requeue" THEN "waiting" ELSE "unknown",
                                ![t][n].prep = IF Bug = "unsure_requeue" THEN {} ELSE @,
                                ![t][n].wrote = IF Bug = "unsure_requeue" THEN FALSE ELSE @]
  /\ holds' = IF Bug = "unsure_requeue" THEN holds ELSE [holds EXCEPT ![t] = @ \cup {"undecided"}]
  /\ used' = [used EXCEPT !.fail = @ + 1]
  /\ UNCHANGED <<up, steer, pend, wake, got, again, read>>

\* T5 受領。差し込みを引き継いだ Turn で、一部の番号だけが来たら、その入力だけを受領し、
\* 残りは、その Turn への差し込み中にする
Ack(t) ==
  /\ up
  /\ \E n \in Sent(t) :
       /\ turns[t][n].wrote /\ ~turns[t][n].ack
       /\ \E S \in (IF turns[t][n].sep THEN SUBSET turns[t][n].ins \ {{}} ELSE {turns[t][n].ins}) :
            LET rest == turns[t][n].ins \ S IN
            /\ read' = read \cup S
            /\ IF Bug = "ack_all"
               THEN turns' = [turns EXCEPT ![t][n].ack = TRUE] /\ UNCHANGED steer
               ELSE /\ turns' = [turns EXCEPT ![t][n].ack = TRUE, ![t][n].ins = S]
                    /\ steer' = [x \in Extra |-> IF x \in rest THEN [st |-> "written", at |-> n] ELSE steer[x]]
  /\ UNCHANGED <<holds, up, used, pend, wake, got, again>>

Pending(t, n) == IF t = "A" THEN {x \in Extra : steer[x].at = n /\ steer[x].st \in {"saving", "written"}} ELSE {}
Busy(t, n)    == Pending(t, n) # {}

\* T6 完了。差し込んだ入力の結果が分かるまでは、完了にしない
Complete(t) ==
  /\ up
  /\ \E n \in Sent(t) :
       /\ turns[t][n].ack /\ ~Busy(t, n)
       /\ turns' = [turns EXCEPT ![t][n].st = "completed"]
  /\ IF Bug = "signal_only" THEN UNCHANGED wake ELSE Signal(t)
  /\ UNCHANGED <<holds, up, steer, used, pend, got, again, read>>

\* T6 差し込んだ入力がまだ読まれないまま、応答が終わった。プロバイダが、その入力で続けて応答を始めるので、
\* 待ちに移さず、同じ保存の中で、送信済みの新しい Turn にする
CompleteCarry(t) ==
  /\ up /\ t = "A" /\ MaxCarry > 0
  /\ \E n \in Sent(t) :
       LET left == Pending(t, n)
           done == [turns[t] EXCEPT ![n].st = "completed"] IN
       /\ turns[t][n].ack /\ left # {} /\ \A x \in left : steer[x].st = "written"
       /\
          IF Bug = "carry_requeue"
          THEN \* 誤らせた版：待ちに移す。プロバイダは自分でも応答するので、二度届く
               turns' = [turns EXCEPT ![t] = Append(done, New(left))]
          ELSE turns' = [turns EXCEPT ![t] = Append(done, [New(left) EXCEPT !.st = "sent", !.wrote = TRUE,
                                                                            !.prep = left, !.sep = TRUE])]
       /\ steer' = [x \in Extra |-> IF x \in left THEN [st |-> "moved", at |-> 0] ELSE steer[x]]
  /\ Signal(t)
  /\ UNCHANGED <<holds, up, used, pend, got, again, read>>

\* 番号の違う完了の知らせ。設計では状態を変えない
ForeignDone(t) ==
  /\ Bug = "any_completion" /\ up
  /\ \E n \in Sent(t) : /\ turns[t][n].wrote /\ ~turns[t][n].ack
                        /\ turns' = [turns EXCEPT ![t][n].st = "completed"]
  /\ UNCHANGED <<holds, up, steer, used, pend, wake, got, again, read>>

\* 差し込みの途中で Turn が終わったときの、差し込みの始末
SettleSteer(t, n) ==
  steer' = [x \in Extra |-> IF x \in Pending(t, n) THEN [steer[x] EXCEPT !.st = "unknown"] ELSE steer[x]]

\* T7 中断（失敗、上限、プロセスの終了）
Interrupt(t) ==
  /\ up
  /\ \E n \in Sent(t) : /\ turns[t][n].ack
                        /\ turns' = [turns EXCEPT ![t][n].st = "interrupted"]
                        /\ SettleSteer(t, n)
  /\ Signal(t)
  /\ UNCHANGED <<holds, up, used, pend, got, again, read>>

\* T7 利用上限で終わる。続きの「再開」を、まだ作っていないと覚える
LimitHit(t) ==
  /\ up /\ used.limit < MaxLimit
  /\ \E n \in Sent(t) : /\ turns[t][n].ack
                        /\ turns' = [turns EXCEPT ![t][n].st = "interrupted"]
                        /\ SettleSteer(t, n)
  /\ holds' = [holds EXCEPT ![t] = @ \cup {"limit"}]
  /\ used' = [used EXCEPT !.limit = @ + 1, !.owed = @ \cup {t}]
  /\ UNCHANGED <<up, pend, wake, got, again, read>>

\* T12 上限が解けた。ほかに止める理由がなければ、「再開」の入力を一度だけ作り、待ちの Turn に入れる
LimitResume(t) ==
  /\ up /\ t \in used.owed
  /\ CASE Bug = "resume_when_held" -> "limit" \in holds[t]
       [] Bug = "resume_twice" -> holds[t] \subseteq {"limit"} /\ Sent(t) = {}
       [] OTHER -> holds[t] = {"limit"}
  /\ holds' = [holds EXCEPT ![t] = @ \ {"limit"}]
  /\ turns' = [turns EXCEPT ![t] = Place(@, "go")]
  /\ used' = [used EXCEPT !.owed = IF Bug = "resume_twice" THEN @ ELSE @ \ {t},
                          !.arrived = @ \cup {"go"}]
  /\ Signal(t)
  /\ UNCHANGED <<up, steer, pend, got, again, read>>

\* T12 上限が解けた。続きを作らない会話では、止める理由だけが外れる
LimitLift(t) ==
  /\ up /\ "limit" \in holds[t] /\ t \notin used.owed
  /\ holds' = [holds EXCEPT ![t] = @ \ {"limit"}]
  /\ Signal(t)
  /\ UNCHANGED <<turns, up, steer, used, pend, got, again, read>>

\* T7・T8・T12 利用者が止める。書く前なら待ちに戻し、書いた後なら中断にする
Stop(t) ==
  /\ up /\ used.stop < MaxStop
  \* 止めた後は、上限の続きを作らない
  /\ used' = [used EXCEPT !.stop = @ + 1, !.owed = IF Bug = "resume_when_held" THEN @ ELSE @ \ {t}]
  /\ holds' = [holds EXCEPT ![t] = @ \cup {"stopped"}]
  /\ IF Sent(t) = {} THEN turns' = [turns EXCEPT ![t] = NoPrep(@)] /\ UNCHANGED steer
     ELSE LET n == Min(Sent(t))
              r == turns[t][n]
              \* まとめたTurnを、一つも受領しないうちに止めた。どれが読まれたか分からない
              open == IF r.wrote /\ r.sep /\ ~r.ack THEN r.ins ELSE {} IN
          /\ turns' = [turns EXCEPT ![t][n].st = IF r.wrote THEN "interrupted" ELSE "waiting",
                                    ![t][n].prep = IF r.wrote THEN @ ELSE {},
                                    ![t][n].ins = @ \ open]
          /\ steer' = [x \in Extra |-> IF x \in open THEN [st |-> "unknown", at |-> n]
                                       ELSE IF x \in Pending(t, n) THEN [steer[x] EXCEPT !.st = "unknown"] ELSE steer[x]]
  /\ UNCHANGED <<up, pend, wake, got, again, read>>

\* T8 プロセスが何も出さずに終わったと確かめた。一度だけ待ちに戻す（前提 P1）
SilentEnd(t) ==
  /\ up
  /\ \E n \in Sent(t) :
       /\ turns[t][n].wrote /\ ~turns[t][n].ack
       /\ IF turns[t][n].retried
          THEN /\ turns' = [turns EXCEPT ![t][n].st = "interrupted"] /\ UNCHANGED got
          ELSE /\ turns' = [turns EXCEPT ![t][n].st = "waiting", ![t][n].wrote = FALSE, ![t][n].prep = {},
                                         ![t][n].retried = TRUE]
               /\ Deliver(turns[t][n].prep, 0 - 1)
  /\ UNCHANGED <<holds, up, steer, used, pend, wake, again, read>>

\* T9 落ちる
Crash ==
  /\ up /\ used.crash < MaxCrash
  /\ up' = FALSE
  /\ used' = [used EXCEPT !.crash = @ + 1]
  /\ wake' = [t \in Threads |-> FALSE]
  /\ UNCHANGED <<turns, holds, steer, pend, got, again, read>>

\* T10 起動し直す。続けて 2 回落ちたら、利用者が確かめるまで全部を止める
Restarted(r) ==
  IF r.st = "sent"
  THEN CASE Bug = "requeue_on_restart" /\ ~r.ack -> [r EXCEPT !.st = "waiting", !.prep = {}]
         [] Bug = "forget_sent" -> r
         [] OTHER -> [r EXCEPT !.st = IF r.ack THEN "interrupted" ELSE "unknown"]
  ELSE IF r.st = "waiting" THEN [r EXCEPT !.prep = {}] ELSE r
Restart ==
  LET ts == [t \in Threads |-> [n \in DOMAIN turns[t] |-> Restarted(turns[t][n])]] IN
  /\ ~up /\ up' = TRUE
  /\ turns' = ts
  /\ holds' = [t \in Threads |->
        holds[t] \cup (IF \E n \in DOMAIN ts[t] : ts[t][n].st = "unknown" THEN {"undecided"} ELSE {})
                 \cup (IF used.crash >= 2 THEN {"recovery"} ELSE {})]
  /\ steer' = [x \in Extra |-> IF steer[x].st \in {"saving", "written"} THEN [steer[x] EXCEPT !.st = "unknown"] ELSE steer[x]]
  /\ wake' = [t \in Threads |-> TRUE]
  /\ UNCHANGED <<used, pend, got, again, read>>

\* T11 不明を利用者が決める
Decide(t, n, resend) ==
  /\ up /\ turns[t][n].st = "unknown"
  /\ resend => used.resend < MaxResend
  /\ LET one == [turns[t] EXCEPT ![n].st = "interrupted"]
         ts  == IF resend THEN Append(NoPrep(one), Again(turns[t][n].ins)) ELSE one
     IN /\ turns' = [turns EXCEPT ![t] = ts]
        /\ holds' = [holds EXCEPT ![t] =
             IF \E k \in DOMAIN ts : ts[k].st = "unknown" THEN @ ELSE @ \ {"undecided"}]
  /\ used' = IF resend THEN [used EXCEPT !.resend = @ + 1] ELSE used
  /\ again' = [i \in Inputs |-> IF resend /\ i \in turns[t][n].ins THEN again[i] + 1 ELSE again[i]]
  /\ Signal(t)
  /\ UNCHANGED <<up, steer, pend, got, read>>

\* T12 利用者が再開する、確かめる
Release(t, why) ==
  /\ up /\ why \in holds[t]
  /\ holds' = [holds EXCEPT ![t] = @ \ {why}]
  /\ Signal(t)
  /\ UNCHANGED <<turns, up, steer, used, pend, got, again, read>>

\* T13 差し込む。保存してから書く
SteerSave(x) ==
  /\ up /\ steer[x].st = "none"
  \* 不明のTurnか、止める理由があるときは、差し込まない
  /\ Bug = "steer_when_held" \/ (holds["A"] = {} /\ ~Has("A", "unknown"))
  /\ \E n \in Sent("A") : turns["A"][n].ack /\ steer' = [steer EXCEPT ![x] = [st |-> "saving", at |-> n]]
  /\ used' = [used EXCEPT !.arrived = @ \cup {x}]
  /\ UNCHANGED <<turns, holds, up, pend, wake, got, again, read>>
SteerWrite(x) ==
  /\ up /\ steer[x].st = "saving"
  /\ steer' = [steer EXCEPT ![x].st = "written"]
  /\ Deliver({x}, 1)
  /\ UNCHANGED <<turns, holds, up, used, pend, wake, again, read>>
SteerFails(x) ==         \* 1 バイトも書けなかった。待ちの Turn に移す
  /\ up /\ steer[x].st = "saving" /\ used.fail < MaxFail
  /\ steer' = [steer EXCEPT ![x] = [st |-> "moved", at |-> 0]]
  /\ turns' = [turns EXCEPT !["A"] = Place(@, x)]
  /\ used' = [used EXCEPT !.fail = @ + 1]
  /\ IF Bug = "unclear_returns" THEN Deliver({x}, 1) ELSE UNCHANGED got
  /\ Signal("A")
  /\ UNCHANGED <<holds, up, pend, again, read>>
SteerAccepted(x) ==
  /\ up /\ steer[x].st = "written" /\ steer' = [steer EXCEPT ![x].st = "accepted"]
  /\ read' = read \cup {x}
  /\ UNCHANGED <<turns, holds, up, used, pend, wake, got, again>>
SteerRejected(x) ==      \* 断られた。待ちの Turn に移す
  /\ up /\ steer[x].st = "written"
  /\ steer' = [steer EXCEPT ![x] = [st |-> "moved", at |-> 0]]
  /\ turns' = [turns EXCEPT !["A"] = Place(@, x)]
  /\ Deliver({x}, 0 - 1)
  /\ Signal("A")
  /\ UNCHANGED <<holds, up, used, pend, again, read>>
SteerLost(x) ==          \* 返事がない
  /\ up /\ steer[x].st = "written" /\ steer' = [steer EXCEPT ![x].st = "unknown"]
  /\ UNCHANGED <<turns, holds, up, used, pend, wake, got, again, read>>
SteerDecide(x, resend) ==
  /\ up /\ steer[x].st = "unknown"
  /\ resend => used.resend < MaxResend
  /\ steer' = [steer EXCEPT ![x].st = IF resend THEN "moved" ELSE "accepted"]
  \* 送り直すときは、待ちに混ぜず、新しい Turn にする。準備中のものより先になるので、準備をやり直す
  /\ turns' = IF ~resend THEN turns
              ELSE [turns EXCEPT !["A"] = Append(IF Bug = "resend_keeps_prep" THEN @ ELSE NoPrep(@), Again({x}))]
  /\ used' = IF resend THEN [used EXCEPT !.resend = @ + 1] ELSE used
  /\ again' = IF resend THEN [again EXCEPT ![x] = @ + 1] ELSE again
  /\ Signal("A")
  /\ UNCHANGED <<holds, up, pend, got, read>>

\* T14 プロバイダが自分から応答を始める
SelfStart(t) ==
  /\ up /\ used.self < MaxSelf /\ turns[t] # <<>>
  /\ Bug = "self_ignores_sent" \/ Sent(t) = {}
  /\ turns' = [turns EXCEPT ![t] = Append(NoPrep(@), [New({}) EXCEPT !.st = "sent", !.ack = TRUE, !.wrote = TRUE])]
  /\ used' = [used EXCEPT !.self = @ + 1, !.owed = @ \ {t}]
  /\ UNCHANGED <<holds, up, steer, pend, wake, got, again, read>>

\* T15 利用者が、待ちの入力を取り下げる。準備中なら、準備もやり直す。送ると決めた後はできない
Drop(t, n, i) ==
  /\ up /\ used.drop < MaxDrop
  /\ turns[t][n].st = "waiting" /\ i \in turns[t][n].ins
  /\ turns' = [turns EXCEPT ![t][n].ins = @ \ {i},
                            ![t][n].prep = IF Bug = "drop_keeps_prep" THEN @ ELSE {},
                            ![t][n].st = IF turns[t][n].ins = {i} THEN "interrupted" ELSE @]
  /\ used' = [used EXCEPT !.drop = @ + 1, !.gone = @ \cup {i}]
  /\ Signal(t)
  /\ UNCHANGED <<holds, up, steer, pend, got, again, read>>

\* T16 巻き戻し。応答した順は持たないので、番号の順で代える：戻る先より後の、終わった Turn を全部取り消す。
\* 取り消した Turn に届いた入力のうち、前から待っていたもの（終わっていない依頼と、残る Turn から出した依頼への返信）は、
\* もう一度届ける。ほかは会話から外れる。上限の続きとは組み合わせない
Rewind(t) ==
  /\ up /\ used.rewind < MaxRewind
  /\ Sent(t) = {} /\ ~Has(t, "unknown")
  /\ t = "A" => \A x \in Extra : steer[x].st # "unknown"
  /\ LET done == {n \in DOMAIN turns[t] : turns[t][n].st \in Ended /\ ~turns[t][n].un} IN
     \E m \in done :
       LET S == {n \in done : n > m}
           aside == {x \in Extra : t = "A" /\ steer[x].st = "accepted" /\ steer[x].at \in S}
           read_there == UNION {turns[t][n].ins : n \in S} \cup aside
           owed == {i \in read_there : \/ i = "req" /\ "rep" \notin used.arrived
                                       \/ i = "rep" /\ used.from \notin S}
           given == IF Bug = "rewind_drops" THEN {} ELSE owed     \* 誤らせた版：もう一度届けない
           marked == NoPrep([n \in DOMAIN turns[t] |->
                              IF n \in S THEN [turns[t][n] EXCEPT !.un = TRUE] ELSE turns[t][n]])
           after == IF given = {} THEN marked ELSE Append(marked, Again(given))
       IN /\ S # {}
          /\ turns' = [turns EXCEPT ![t] = after]
          /\ holds' = IF \E n \in DOMAIN after : after[n].st = "waiting"
                      THEN [holds EXCEPT ![t] = @ \cup {"stopped"}] ELSE holds
          /\ steer' = [x \in Extra |-> IF x \in aside THEN [steer[x] EXCEPT !.st = "undone"] ELSE steer[x]]
          /\ used' = [used EXCEPT !.rewind = @ + 1, !.owed = @ \ {t}, !.rew = @ \cup (read_there \ owed)]
          /\ again' = [i \in Inputs |-> IF i \in given THEN again[i] + 1 ELSE again[i]]
  /\ Signal(t)
  /\ UNCHANGED <<up, pend, got, read>>

--------------------------------------------------------------------------
Working(t, i) == \E n \in Sent(t) : turns[t][n].ack /\ i \in turns[t][n].ins

\* M1・M2 メッセージの保存と、相手の待ちに入ることを、一度に行う
Send(from, i, cause, to) ==
  /\ up /\ Working(from, cause) /\ i \notin used.arrived
  /\ used' = [used EXCEPT !.arrived = @ \cup {i},
                          !.from = IF i = "req" /\ MaxRewind > 0 THEN Min(Sent(from)) ELSE @]
  /\ CASE Bug = "split_delivery" -> pend' = pend \cup {[i |-> i, to |-> to]} /\ UNCHANGED <<turns, wake>>
       [] Bug = "drop_when_busy" /\ Sent(to) # {} -> UNCHANGED <<turns, wake, pend>>
       [] OTHER -> turns' = [turns EXCEPT ![to] = Place(@, i)] /\ Signal(to) /\ UNCHANGED pend
  /\ UNCHANGED <<holds, up, steer, got, again, read>>
\* 誤らせた版：保存と配送を分ける。間で落ちると配送を忘れる
LateDeliver ==
  /\ Bug = "split_delivery" /\ up /\ pend # {}
  /\ \E m \in pend : turns' = [turns EXCEPT ![m.to] = Place(@, m.i)] /\ pend' = pend \ {m} /\ Signal(m.to)
  /\ UNCHANGED <<holds, up, steer, used, got, again, read>>
ForgetPending ==
  /\ Bug = "split_delivery" /\ ~up /\ pend # {} /\ pend' = {}
  /\ UNCHANGED <<turns, holds, up, steer, used, wake, got, again, read>>

SendRequest == Send("A", "req", "u1", "B")
SendReply   == Send("B", "rep", "req", "A")

Next ==
  \/ \E i \in Users : Arrive(i)
  \/ \E t \in Threads : \/ Prepare(t) \/ LoseSignal(t) \/ Commit(t) \/ Write(t) \/ Ack(t)
                        \/ Complete(t) \/ CompleteCarry(t) \/ ForeignDone(t) \/ Interrupt(t) \/ Stop(t)
                        \/ SilentEnd(t) \/ SelfStart(t)
                        \/ WriteFails(t) \/ Unsure(t) \/ LimitHit(t) \/ LimitResume(t) \/ LimitLift(t)
                        \/ \E why \in {"stopped", "recovery"} : Release(t, why)
                        \/ \E n \in DOMAIN turns[t] : \E r \in BOOLEAN : Decide(t, n, r)
                        \/ \E n \in DOMAIN turns[t] : \E i \in turns[t][n].ins : Drop(t, n, i)
                        \/ Rewind(t)
  \/ Crash \/ Restart
  \/ \E x \in Extra : \/ SteerSave(x) \/ SteerWrite(x) \/ SteerAccepted(x) \/ SteerRejected(x) \/ SteerLost(x)
                      \/ SteerFails(x)
                      \/ \E r \in BOOLEAN : SteerDecide(x, r)
  \/ SendRequest \/ SendReply \/ LateDeliver \/ ForgetPending

--------------------------------------------------------------------------
\* 安全の性質
Places(i) == {<<t, n>> \in Threads \X (1..12) : n \in DOMAIN turns[t] /\ i \in turns[t][n].ins}
Live(i)   == {p \in Places(i) : ~turns[p[1]][p[2]].un}
Aside(i)  == IF i \in Extra /\ steer[i].st \in {"saving", "written", "accepted", "unknown"} THEN 1 ELSE 0

ACZ1 == \A t \in Threads : \A n \in DOMAIN turns[t] : turns[t][n].wrote => turns[t][n].st # "waiting"
ACZ2 == \A i \in Inputs : got[i] <= 1 + again[i]
\* 巻き戻しで会話から外れたもののほかは、取り消していない所にある
ACZ3 == \A i \in used.arrived \ (used.gone \cup used.rew) : Cardinality(Live(i)) + Aside(i) >= 1
ACZ4 == \A t \in Threads : Cardinality(Sent(t)) <= 1
Done == \A t \in Threads : \A n \in DOMAIN turns[t] : turns[t][n].st = "completed" => turns[t][n].ack

\* 受領した Turn には、「始めた」という知らせの来た入力だけがある。違うと、読まれていない入力が、
\* 落ちた後に「届いた」とされ、利用者の判断の根拠にも使われる
ReadOnly == \A t \in Threads : \A n \in DOMAIN turns[t] : turns[t][n].ack => turns[t][n].ins \subseteq read

\* 前後の状態で確かめる性質
ACZ6 == [][\A t \in Threads : /\ Len(turns'[t]) >= Len(turns[t])
             /\ \A n \in DOMAIN turns[t] : turns[t][n].st \in Ended => turns'[t][n].st = turns[t][n].st]_vars
ACZ7 == [][(~up /\ up') => \A t \in Threads : \A n \in DOMAIN turns'[t] : turns'[t][n].st # "sent"]_vars
ACZ8 == [][\A t \in Threads : Has(t, "unknown") =>
             \A n \in DOMAIN turns[t] : turns[t][n].st = "waiting" => turns'[t][n].st # "sent"]_vars

\* 取り下げた入力は、その後に送られない
Dropped == [][\A i \in used.gone : got'[i] <= got[i]]_vars

\* 送り直した待ちの Turn があれば、ほかの待ちを先に送らない
ResentFirst == [][\A t \in Threads : LET w == {n \in DOMAIN turns[t] : turns[t][n].st = "waiting"} IN
                     \A n \in w : turns'[t][n].st = "sent" /\ Resent(turns[t], w) # {} =>
                        n = Min(Resent(turns[t], w))]_vars

\* 不明のTurnか、止める理由がある間は、差し込みを始めない
NoSteerHeld == [][(\E x \in Extra : steer[x].st = "none" /\ steer'[x].st = "saving") => holds["A"] = {} /\ ~Has("A", "unknown")]_vars

\* ほかに止める理由がある間は、上限の続きを作らない
NoResumeHeld == [][("go" \in used'.arrived \ used.arrived) =>
                     \E t \in Threads : holds[t] = {"limit"} /\ holds'[t] = {}]_vars

\* いつか起きる性質
Fair ==
  /\ \A t \in Threads : /\ WF_vars(Prepare(t)) /\ WF_vars(Commit(t)) /\ WF_vars(Write(t))
                        /\ WF_vars(Ack(t) \/ SilentEnd(t)) /\ WF_vars(Complete(t) \/ CompleteCarry(t) \/ Interrupt(t))
                        /\ WF_vars(LoseSignal(t)) /\ WF_vars(LimitResume(t)) /\ WF_vars(LimitLift(t))
  /\ WF_vars(Restart)
  /\ \A x \in Extra : WF_vars(SteerWrite(x)) /\ WF_vars(SteerAccepted(x) \/ SteerRejected(x) \/ SteerLost(x))
  /\ WF_vars(LateDeliver)
People ==    \* 利用者も、いつかは決める
  \A t \in Threads : /\ \A why \in {"stopped", "recovery"} : WF_vars(Release(t, why))
                     /\ WF_vars(\E n \in DOMAIN turns[t] : Decide(t, n, FALSE))

Spec     == Init /\ [][Next]_vars /\ Fair
SpecUser == Spec /\ People

NoWait(t) == \A n \in DOMAIN turns[t] : turns[t][n].st # "waiting"
ACZ5  == \A t \in Threads : <>[](up /\ holds[t] = {}) => <>[]NoWait(t)
Over(i) == \A p \in Places(i) : turns[p[1]][p[2]].st \in Ended
ACZ12 == ("rep" \in used.arrived) ~> ((Live("rep") # {} /\ Over("rep")) \/ "rep" \in used.gone \cup used.rew)
=============================================================================
