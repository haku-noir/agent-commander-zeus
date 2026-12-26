#!/bin/sh
# 調べる範囲ごとの設定を作る
# ---- AczTurn
cfg() {
case $4 in 0) x='{}';; 1) x='{"ux"}';; *) x='{"ux", "uy"}';; esac
cat > "$1.cfg" <<E
SPECIFICATION $9
CONSTANTS
  Users = $7
  MaxCrash = $2
  MaxStop = $3
  Extra = $x
  MaxSelf = $5
  MaxResend = $6
  MaxDrop = ${11:-0}
  MaxCarry = ${12:-0}
  MaxFail = ${13:-0}
  MaxLimit = ${14:-0}
  MaxRewind = ${15:-0}
  Bug = "$8"
INVARIANTS ACZ1 ACZ2 ACZ3 ACZ4 Done ReadOnly
PROPERTIES ACZ6 ACZ7 ACZ8 NoSteerHeld Dropped NoResumeHeld ResentFirst ${10}
E
}
#   名前              落 停 差 自 再  利用者の入力      誤り 仕様     いつか起きる性質
cfg s1_crash2_stop1    2 1 0 0 1 '{"u1", "u2"}' none Spec     ""
cfg s2_steer           1 1 1 0 1 '{"u1"}'       none Spec     ""
cfg s3_steer_self      1 0 1 1 1 '{"u1"}'       none Spec     ""
cfg s4_all             1 1 1 1 1 '{"u1", "u2"}' none Spec     ""
cfg s4b_all_u1         1 1 1 1 1 '{"u1"}'       none Spec     ""
cfg s6_all_crash2_u1   2 1 1 1 1 '{"u1"}'       none Spec     ""
cfg s5_all_crash2      2 1 1 1 1 '{"u1", "u2"}' none Spec     ""
cfg l1_reply           1 1 0 1 1 '{"u1"}'       none SpecUser "ACZ5 ACZ12"
cfg l2_steer           1 0 1 0 1 '{"u1"}'       none SpecUser "ACZ5 ACZ12"
cfg l3_no_user         1 1 0 0 0 '{"u1"}'       none Spec     "ACZ5"
#   取り下げを入れたもの                                                    最後が取り下げの回数
cfg d1_drop            1 1 0 0 1 '{"u1"}'       none Spec     "" 1
cfg d2_drop_steer_self 1 0 1 1 1 '{"u1"}'       none Spec     "" 1
cfg d3_drop_two_inputs 1 0 0 0 0 '{"u1", "u2"}' none Spec     "" 2
cfg d4_drop_live       1 0 0 0 1 '{"u1"}'       none SpecUser "ACZ5 ACZ12" 1
cfg b10_drop_keeps_prep 0 0 0 0 0 '{"u1", "u2"}' drop_keeps_prep Spec "" 1

#   差し込みが読まれずに応答が終わるもの                                     最後が、その有無
cfg c1_carry           1 1 1 0 1 '{"u1"}'       none Spec     "" 0 1
cfg c2_carry_self_drop 1 0 1 1 0 '{"u1"}'       none Spec     "" 1 1
cfg c3_carry_live      1 0 1 0 0 '{"u1"}'       none SpecUser "ACZ5 ACZ12" 0 1
#   差し込みが2つで、まとめて引き継ぐもの
cfg e1_two             1 0 2 0 1 '{"u1"}'       none Spec     "" 0 1
cfg e2_two_stop_drop   0 1 2 0 0 '{"u1"}'       none Spec     "" 1 1
cfg e3_two_live        1 0 2 0 0 '{"u1"}'       none SpecUser "ACZ5 ACZ12" 0 1
cfg e4_two_self        1 0 2 1 0 '{"u1"}'       none Spec     "" 0 1
cfg e5_two_stop_resend  0 1 2 0 1 '{"u1"}'       none Spec     "" 0 1
cfg b20_resend_keeps_prep 0 0 1 0 1 '{"u1", "u2"}' resend_keeps_prep Spec ""
cfg b13_ack_all        0 0 2 0 0 '{"u1"}'       ack_all Spec  "" 0 1
cfg b12_steer_when_held 1 0 1 1 0 '{"u1"}'     steer_when_held Spec ""
cfg b11_carry_requeue  0 0 1 0 0 '{"u1"}'       carry_requeue Spec "" 0 1

#   書けなかったか、書けたか分からないもの                                  取り下げ、引き継ぎの後が、その回数
cfg f1_fail            1 1 0 0 1 '{"u1"}'       none Spec     "" 0 0 2
cfg f2_fail_steer      1 1 1 0 1 '{"u1"}'       none Spec     "" 0 0 1
cfg f3_fail_carry_self 1 0 1 1 0 '{"u1"}'       none Spec     "" 0 1 1
cfg f4_fail_live       1 0 1 0 1 '{"u1"}'       none SpecUser "ACZ5 ACZ12" 0 0 1
#   利用上限で終わり、続きを作るもの                                         最後が、上限の回数
cfg g1_limit           1 1 0 0 1 '{"u1", "u2"}' none Spec     "" 0 0 0 1
cfg g2_limit_steer_self 1 1 1 1 0 '{"u1"}'      none Spec     "" 0 0 0 1
cfg g3_limit_fail      1 1 0 0 1 '{"u1"}'       none Spec     "" 1 0 1 1
cfg g4_limit_live      1 1 0 0 0 '{"u1"}'       none SpecUser "ACZ5 ACZ12" 0 0 0 1
cfg b14_unclear_returns 0 0 0 0 0 '{"u1"}'      unclear_returns Spec "" 0 0 1
cfg b15_unclear_steer  0 0 1 0 0 '{"u1"}'       unclear_returns Spec "" 0 0 1
cfg b16_unsure_requeue 0 0 0 0 0 '{"u1"}'       unsure_requeue Spec "" 0 0 1
cfg b17_resume_twice   0 0 0 0 0 '{"u1"}'       resume_twice Spec "" 0 0 0 1
cfg b18_resume_when_held 0 1 0 0 0 '{"u1"}'     resume_when_held Spec "" 0 0 0 1

#   巻き戻しを入れたもの                                                    最後が、巻き戻しの回数
cfg r1_rewind_steer    1 1 1 0 1 '{"u1"}'       none Spec     "" 0 0 0 0 1
cfg r2_rewind_live     1 1 0 0 1 '{"u1"}'       none SpecUser "ACZ5 ACZ12" 0 0 0 0 1
cfg b21_rewind_drops   0 0 0 0 0 '{"u1"}'       rewind_drops Spec "" 0 0 0 0 1
#   わざと決まりを外したもの
cfg b1_write_first         1 0 0 0 0 '{"u1"}' write_first Spec ""
cfg b2_requeue             1 0 0 0 0 '{"u1"}' requeue_on_restart Spec ""
cfg b3_forget_sent         1 0 0 0 0 '{"u1"}' forget_sent Spec ""
cfg b4_ignore_unknown      1 0 0 0 1 '{"u1", "u2"}' ignore_unknown Spec ""
cfg b5_drop_when_busy      0 0 0 0 0 '{"u1"}' drop_when_busy Spec ""
cfg b6_split_delivery      1 0 0 0 0 '{"u1"}' split_delivery Spec ""
cfg b7_any_completion      0 0 0 0 0 '{"u1"}' any_completion Spec ""
cfg b8_self_ignores_sent   0 0 0 1 0 '{"u1"}' self_ignores_sent Spec ""
cfg b19_resend_last        1 0 0 0 1 '{"u1", "u2"}' resend_last Spec ""
cfg b9_signal_only         0 0 0 0 0 '{"u1"}' signal_only SpecUser "ACZ5 ACZ12"

# ---- AczMessage
# cfg 名前 Threads 依頼の組 質問の組 新しいメッセージ 止まるTurn 往復の上限 外す決まり いつか起きる性質 利用者の判断 引き受けと取り下げ 消す会話
cfg() { cat > "$1.cfg" <<E
SPECIFICATION Spec
CONSTANTS
  Threads = $2
  ReqPairs <- $3
  AskPairs <- $4
  MaxMsg = $5
  MaxBad = $6
  Limit = $7
  Bug = $8
  MaxAsk = ${10:-0}
  Accepts = ${11:-FALSE}
  MaxGone = ${12:-0}
INVARIANTS NoSilentStop ACZ13
PROPERTIES Once NoNag HaltTold ${13-AnswerArrives} $9
E
}
cfg m1_two        '{"A", "B"}'      Req2 Ask2 2 1 6 '{}' ACZ14
cfg m1b_two_all   '{"A", "B"}'      Req2 Ask2 2 1 6 '{}' "" 1 TRUE 1
cfg m1c_one_all   '{"A", "B"}'      Req2 Ask2 1 1 4 '{}' ACZ14 1 TRUE 1
cfg m2_three      '{"A", "B", "C"}' Req3 Ask3 3 1 6 '{}' ""
cfg m3_mutual     '{"A", "B"}'      ReqM Ask2 3 0 6 '{}' ACZ14
cfg m4_no_cycle   '{"A", "B"}'      Req2 Ask2 2 1 6 '{"no_cycle"}' ""
cfg m5_three_all  '{"A", "B", "C"}' Req3 Ask3 2 1 6 '{}' "" 1 TRUE 1
cfg m6_mutual_all '{"A", "B"}'      ReqM Ask2 2 1 6 '{}' "" 1 TRUE 1
cfg x1_old_rule   '{"A", "B"}'      Req2 Ask2 2 0 9 '{"old_question_rule", "no_cycle"}' ""
cfg x2_recv_only  '{"A", "B"}'      Req2 Ask2 1 0 9 '{"receiver_only", "no_cycle"}' ""
cfg x3_no_cycle   '{"A", "B"}'      ReqM Ask2 2 0 9 '{"no_cycle"}' ""
cfg x4_no_limit   '{"A", "B"}'      Req2 Ask2 1 0 3 '{"no_limit"}' ACZ14
cfg x5_no_halt    '{"A", "B"}'      Req2 Ask2 1 1 9 '{"no_halt_notice"}' ""
cfg x6_drop_answer '{"A", "B"}'     Req2 Ask2 1 0 9 '{"drop_answer"}' "" 1
cfg x7_gone_silent '{"A", "B"}'     Req2 Ask2 1 0 9 '{"gone_silent"}' "" 0 FALSE 1
cfg x8_ask_ignored '{"A", "B"}'     Req2 Ask2 1 0 9 '{"ask_ignored"}' "" 1
cfg x9_end_only   '{"A", "B"}'      Req2 Ask2 2 0 9 '{"end_only"}' "" 0 TRUE
cfg x10_drop_silent '{"A", "B"}'    Req2 Ask2 1 0 9 '{"drop_silent"}' "" 0 FALSE 1
cfg x11_ok_only   '{"A", "B"}'      Req2 Ask2 1 1 9 '{"ok_only"}' "" 0 FALSE 1
cfg m5b_three_all_small '{"A", "B", "C"}' Req3 Ask3 2 0 4 '{}' "" 1 TRUE 1
cfg m5c_three_all_limit4 '{"A", "B", "C"}' Req3 Ask3 2 1 4 '{}' "" 1 TRUE 1
