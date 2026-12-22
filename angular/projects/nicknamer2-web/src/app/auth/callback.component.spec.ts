import { TestBed } from '@angular/core/testing';
import { Router } from '@angular/router';

import { AuthService } from './auth.service';
import { CallbackComponent } from './callback.component';

describe('CallbackComponent', () => {
  function setup() {
    const handleCallback = vi.fn<AuthService['handleCallback']>();
    const navigate = vi.fn<Router['navigate']>().mockResolvedValue(true);
    TestBed.configureTestingModule({
      providers: [
        { provide: AuthService, useValue: { handleCallback } },
        { provide: Router, useValue: { navigate } },
      ],
    });
    const fixture = TestBed.createComponent(CallbackComponent);
    return { fixture, handleCallback, navigate };
  }

  it('opens the dashboard after completing login', async () => {
    const { fixture, handleCallback, navigate } = setup();
    handleCallback.mockResolvedValue('test-token');
    fixture.detectChanges();
    await fixture.whenStable();

    expect(navigate).toHaveBeenCalledWith(['/dashboard']);
  });

  it('shows the login error and stays on the callback page', async () => {
    const { fixture, handleCallback, navigate } = setup();
    handleCallback.mockRejectedValue(new Error('Login expired'));
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('Login expired');
    expect(navigate).not.toHaveBeenCalled();
  });
});
