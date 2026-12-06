def fixture
  send(:x); eval('1'); define_method(:a) {}; inject(1); include M; extend N; instance_eval {}
end

send(:x); eval('1'); define_method(:a) {}; inject(1); include M; extend N; instance_eval {}
