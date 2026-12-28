(module
  ;; Optional pure scalar math host imports provided by tacet-adapter-wasm
  (import "tacet_dsp" "sin_f32" (func $sin (param f32) (result f32)))
  (import "tacet_dsp" "exp_f32" (func $exp (param f32) (result f32)))
  (import "tacet_dsp" "pow2_f32" (func $pow2 (param f32) (result f32)))

  ;; 2 pages (128 KiB):
  ;;   0..16384     : left[4096] f32
  ;;   16384..32768 : right[4096] f32
  ;;   32768..32832 : pedal_down[16] i32
  ;;   32832        : sample_rate f32
  ;;   32836        : next_steal i32
  ;;   33024..34560 : 24 voices * 64 bytes
  (memory (export "memory") 2)

  (func (export "tacet_synth_left_ptr") (result i32)
    i32.const 0)

  (func (export "tacet_synth_right_ptr") (result i32)
    i32.const 16384)

  (func (export "tacet_synth_init") (param $sr f32)
    (local $i i32)
    (f32.store (i32.const 32832) (f32.max (local.get $sr) (f32.const 8000.0)))
    (i32.store (i32.const 32836) (i32.const 0))
    ;; Clear pedals
    (local.set $i (i32.const 0))
    (loop $clr_ped
      (i32.store (i32.add (i32.const 32768) (i32.mul (local.get $i) (i32.const 4))) (i32.const 0))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $clr_ped (i32.lt_u (local.get $i) (i32.const 16)))
    )
    ;; Clear 24 voices
    (local.set $i (i32.const 0))
    (loop $clr_v
      (i32.store (i32.add (i32.const 33024) (i32.mul (local.get $i) (i32.const 64))) (i32.const 0))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $clr_v (i32.lt_u (local.get $i) (i32.const 24)))
    )
  )

  (func (export "tacet_synth_note_on") (param $ch i32) (param $midi i32) (param $vel i32)
    (local $i i32)
    (local $base i32)
    (local $slot i32)
    (local $vel_norm f32)
    (local $freq f32)
    (local $pan f32)

    ;; Re-strike damping on same channel+midi
    (local.set $i (i32.const 0))
    (loop $restrike
      (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $i) (i32.const 64))))
      (if (i32.and
            (i32.ne (i32.load (local.get $base)) (i32.const 0))
            (i32.eq (i32.load (i32.add (local.get $base) (i32.const 8))) (local.get $midi)))
        (then
          (i32.store (i32.add (local.get $base) (i32.const 12)) (i32.const 1))
          (i32.store (i32.add (local.get $base) (i32.const 16)) (i32.const 0))
        )
      )
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $restrike (i32.lt_u (local.get $i) (i32.const 24)))
    )

    ;; Find free slot
    (local.set $slot (i32.const -1))
    (local.set $i (i32.const 0))
    (block $found
      (loop $scan
        (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $i) (i32.const 64))))
        (if (i32.eqz (i32.load (local.get $base)))
          (then
            (local.set $slot (local.get $i))
            (br $found)
          )
        )
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br_if $scan (i32.lt_u (local.get $i) (i32.const 24)))
      )
    )
    (if (i32.lt_s (local.get $slot) (i32.const 0))
      (then
        (local.set $slot (i32.load (i32.const 32836)))
        (i32.store (i32.const 32836) (i32.rem_u (i32.add (local.get $slot) (i32.const 1)) (i32.const 24)))
      )
    )

    (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $slot) (i32.const 64))))
    (local.set $vel_norm
      (f32.div
        (f32.max (f32.const 1.0) (f32.convert_i32_s (local.get $vel)))
        (f32.const 127.0)))
    (local.set $freq
      (f32.mul
        (f32.const 440.0)
        (call $pow2
          (f32.div
            (f32.sub (f32.convert_i32_s (local.get $midi)) (f32.const 69.0))
            (f32.const 12.0)))))
    (local.set $pan
      (f32.min (f32.const 0.85)
        (f32.max (f32.const 0.15)
          (f32.div (f32.sub (f32.convert_i32_s (local.get $midi)) (f32.const 36.0)) (f32.const 56.0)))))

    (i32.store (local.get $base) (i32.const 1))
    (i32.store (i32.add (local.get $base) (i32.const 4)) (i32.and (local.get $ch) (i32.const 15)))
    (i32.store (i32.add (local.get $base) (i32.const 8)) (local.get $midi))
    (i32.store (i32.add (local.get $base) (i32.const 12)) (i32.const 0))
    (i32.store (i32.add (local.get $base) (i32.const 16)) (i32.const 0))
    (f32.store (i32.add (local.get $base) (i32.const 20)) (local.get $freq))
    (f32.store (i32.add (local.get $base) (i32.const 24)) (f32.mul (f32.const 0.24) (local.get $vel_norm)))
    (f32.store (i32.add (local.get $base) (i32.const 28)) (local.get $vel_norm))
    (f32.store (i32.add (local.get $base) (i32.const 32)) (f32.const 0.0))
    (f32.store (i32.add (local.get $base) (i32.const 36)) (f32.const 0.0))
    (f32.store (i32.add (local.get $base) (i32.const 40)) (f32.const 0.0))
    (f32.store (i32.add (local.get $base) (i32.const 44)) (f32.const 0.0))
    (f32.store (i32.add (local.get $base) (i32.const 48)) (f32.sub (f32.const 1.0) (f32.mul (local.get $pan) (f32.const 0.32))))
    (f32.store (i32.add (local.get $base) (i32.const 52)) (f32.add (f32.const 0.68) (f32.mul (local.get $pan) (f32.const 0.32))))
  )

  (func (export "tacet_synth_note_off") (param $ch i32) (param $midi i32)
    (local $i i32)
    (local $base i32)
    (local $c i32)
    (local $ped i32)
    (local.set $c (i32.and (local.get $ch) (i32.const 15)))
    (local.set $ped (i32.load (i32.add (i32.const 32768) (i32.mul (local.get $c) (i32.const 4)))))
    (local.set $i (i32.const 0))
    (loop $scan
      (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $i) (i32.const 64))))
      (if (i32.and
            (i32.and
              (i32.ne (i32.load (local.get $base)) (i32.const 0))
              (i32.eq (i32.load (i32.add (local.get $base) (i32.const 4))) (local.get $c)))
            (i32.and
              (i32.eq (i32.load (i32.add (local.get $base) (i32.const 8))) (local.get $midi))
              (i32.eqz (i32.load (i32.add (local.get $base) (i32.const 12))))))
        (then
          (if (i32.ne (local.get $ped) (i32.const 0))
            (then (i32.store (i32.add (local.get $base) (i32.const 16)) (i32.const 1)))
            (else
              (i32.store (i32.add (local.get $base) (i32.const 12)) (i32.const 1))
              (f32.store (i32.add (local.get $base) (i32.const 36)) (f32.const 0.0))
            )
          )
        )
      )
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $scan (i32.lt_u (local.get $i) (i32.const 24)))
    )
  )

  (func (export "tacet_synth_control_change") (param $ch i32) (param $cc i32) (param $val i32)
    (local $c i32)
    (local $down i32)
    (local $i i32)
    (local $base i32)
    (if (i32.ne (local.get $cc) (i32.const 64))
      (then (return)))
    (local.set $c (i32.and (local.get $ch) (i32.const 15)))
    (local.set $down (i32.ge_s (local.get $val) (i32.const 64)))
    (i32.store (i32.add (i32.const 32768) (i32.mul (local.get $c) (i32.const 4))) (local.get $down))
    (if (i32.eqz (local.get $down))
      (then
        (local.set $i (i32.const 0))
        (loop $rel
          (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $i) (i32.const 64))))
          (if (i32.and
                (i32.and
                  (i32.ne (i32.load (local.get $base)) (i32.const 0))
                  (i32.eq (i32.load (i32.add (local.get $base) (i32.const 4))) (local.get $c)))
                (i32.ne (i32.load (i32.add (local.get $base) (i32.const 16))) (i32.const 0)))
            (then
              (i32.store (i32.add (local.get $base) (i32.const 16)) (i32.const 0))
              (i32.store (i32.add (local.get $base) (i32.const 12)) (i32.const 1))
              (f32.store (i32.add (local.get $base) (i32.const 36)) (f32.const 0.0))
            )
          )
          (local.set $i (i32.add (local.get $i) (i32.const 1)))
          (br_if $rel (i32.lt_u (local.get $i) (i32.const 24)))
        )
      )
    )
  )

  (func (export "tacet_synth_all_notes_off")
    (local $i i32)
    (local $base i32)
    (local.set $i (i32.const 0))
    (loop $clr_ped
      (i32.store (i32.add (i32.const 32768) (i32.mul (local.get $i) (i32.const 4))) (i32.const 0))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $clr_ped (i32.lt_u (local.get $i) (i32.const 16)))
    )
    (local.set $i (i32.const 0))
    (loop $rel_all
      (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $i) (i32.const 64))))
      (if (i32.ne (i32.load (local.get $base)) (i32.const 0))
        (then
          (i32.store (i32.add (local.get $base) (i32.const 16)) (i32.const 0))
          (i32.store (i32.add (local.get $base) (i32.const 12)) (i32.const 1))
        )
      )
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $rel_all (i32.lt_u (local.get $i) (i32.const 24)))
    )
  )

  ;; DX-style 2-operator FM Electric Piano render kernel
  (func (export "tacet_synth_render") (param $frames i32)
    (local $f i32)
    (local $v i32)
    (local $base i32)
    (local $dt f32)
    (local $tau f32)
    (local $sum_l f32)
    (local $sum_r f32)
    (local $age f32)
    (local $rel_sec f32)
    (local $env f32)
    (local $freq f32)
    (local $car_p f32)
    (local $mod_p f32)
    (local $mod_idx f32)
    (local $sig f32)

    (if (i32.gt_s (local.get $frames) (i32.const 4096))
      (then (local.set $frames (i32.const 4096))))
    (local.set $dt (f32.div (f32.const 1.0) (f32.load (i32.const 32832))))
    (local.set $tau (f32.const 6.2831855))

    (local.set $f (i32.const 0))
    (loop $frame_loop
      (if (i32.ge_s (local.get $f) (local.get $frames))
        (then (return)))
      (local.set $sum_l (f32.const 0.0))
      (local.set $sum_r (f32.const 0.0))

      (local.set $v (i32.const 0))
      (loop $voice_loop
        (local.set $base (i32.add (i32.const 33024) (i32.mul (local.get $v) (i32.const 64))))
        (if (i32.ne (i32.load (local.get $base)) (i32.const 0))
          (then
            (local.set $age (f32.add (f32.load (i32.add (local.get $base) (i32.const 32))) (local.get $dt)))
            (f32.store (i32.add (local.get $base) (i32.const 32)) (local.get $age))

            (local.set $env (f32.const 1.0))
            (if (i32.ne (i32.load (i32.add (local.get $base) (i32.const 12))) (i32.const 0))
              (then
                (local.set $rel_sec (f32.add (f32.load (i32.add (local.get $base) (i32.const 36))) (local.get $dt)))
                (f32.store (i32.add (local.get $base) (i32.const 36)) (local.get $rel_sec))
                (if (f32.gt (local.get $rel_sec) (f32.const 0.20))
                  (then
                    (i32.store (local.get $base) (i32.const 0))
                    (local.set $env (f32.const 0.0))
                  )
                  (else
                    (local.set $env (call $exp (f32.mul (local.get $rel_sec) (f32.const -24.0))))
                  )
                )
              )
            )

            (if (f32.gt (local.get $env) (f32.const 0.0))
              (then
                ;; Attack * singing FM decay * velocity gain
                (local.set $env
                  (f32.mul
                    (local.get $env)
                    (f32.mul
                      (f32.min (f32.const 1.0) (f32.div (local.get $age) (f32.const 0.004)))
                      (f32.mul
                        (call $exp (f32.mul (local.get $age) (f32.const -0.95)))
                        (f32.load (i32.add (local.get $base) (i32.const 24)))))))
                (local.set $freq (f32.load (i32.add (local.get $base) (i32.const 20))))
                (local.set $car_p (f32.add (f32.load (i32.add (local.get $base) (i32.const 40)))
                                           (f32.mul (local.get $tau) (f32.mul (local.get $freq) (local.get $dt)))))
                (if (f32.ge (local.get $car_p) (local.get $tau))
                  (then (local.set $car_p (f32.sub (local.get $car_p) (local.get $tau)))))
                (f32.store (i32.add (local.get $base) (i32.const 40)) (local.get $car_p))

                ;; Modulator at 14:1 tine ratio (clamped below Nyquist)
                (local.set $mod_p (f32.add (f32.load (i32.add (local.get $base) (i32.const 44)))
                                           (f32.mul (local.get $tau) (f32.mul (f32.mul (local.get $freq) (f32.const 7.0)) (local.get $dt)))))
                (if (f32.ge (local.get $mod_p) (local.get $tau))
                  (then (local.set $mod_p (f32.sub (local.get $mod_p) (local.get $tau)))))
                (f32.store (i32.add (local.get $base) (i32.const 44)) (local.get $mod_p))

                (local.set $mod_idx
                  (f32.mul
                    (f32.add (f32.const 0.25) (f32.mul (f32.const 1.35) (f32.load (i32.add (local.get $base) (i32.const 28)))))
                    (call $exp (f32.mul (local.get $age) (f32.const -6.5)))))

                (local.set $sig
                  (f32.mul
                    (local.get $env)
                    (f32.add
                      (f32.mul (f32.const 0.78)
                        (call $sin (f32.add (local.get $car_p) (f32.mul (local.get $mod_idx) (call $sin (local.get $mod_p))))))
                      (f32.mul (f32.const 0.22)
                        (f32.mul
                          (call $sin (f32.mul (local.get $car_p) (f32.const 2.0)))
                          (call $exp (f32.mul (local.get $age) (f32.const -3.2))))))))

                (local.set $sum_l (f32.add (local.get $sum_l) (f32.mul (local.get $sig) (f32.load (i32.add (local.get $base) (i32.const 48))))))
                (local.set $sum_r (f32.add (local.get $sum_r) (f32.mul (local.get $sig) (f32.load (i32.add (local.get $base) (i32.const 52))))))
              )
            )
          )
        )
        (local.set $v (i32.add (local.get $v) (i32.const 1)))
        (br_if $voice_loop (i32.lt_u (local.get $v) (i32.const 24)))
      )

      ;; Soft saturating output limiter
      (f32.store
        (i32.mul (local.get $f) (i32.const 4))
        (f32.div (local.get $sum_l) (f32.add (f32.const 1.0) (f32.mul (f32.abs (local.get $sum_l)) (f32.const 0.45)))))
      (f32.store
        (i32.add (i32.const 16384) (i32.mul (local.get $f) (i32.const 4)))
        (f32.div (local.get $sum_r) (f32.add (f32.const 1.0) (f32.mul (f32.abs (local.get $sum_r)) (f32.const 0.45)))))

      (local.set $f (i32.add (local.get $f) (i32.const 1)))
      (br $frame_loop)
    )
  )
)
